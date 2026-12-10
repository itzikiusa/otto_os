# Security Review flow

Status: design, 2026-12-09. Branch `feat/security-review-flow` (off `origin/main` d1626c225).
No code in this change; the task plan at the end is what implementation follows.

## Why

The owner, 2026-12-09, condensed:

- The security scan cannot log in. He wants the pentest checks run **with a
  user/password he provides**, against **real domains he owns** (mapped to their
  repositories), **several targets in one run**, not only local services.
- One flow — "Security Review" — that runs the whole thing: choose the scope
  (SAST, DAST, both, dependencies, …), configure DAST and what to scan, add
  masked credentials, scan and follow up with proper checks (Strix's skill
  modules folded into our checklist), let AI triage the findings
  (confirmed / questionable / dismissed), and show the full review.
- Flows refuse image attachments; they should accept them.
- Every flow agent receives a very long block of repository information; is it
  needed?
- A flow reviewer reported "the checklist I was given stops at #113, so I
  could not see #114–#136 … I could not list the repo roots". Large context
  must reach agents as files, complete.
- **Provider independence**: the flow must work with any provider and model
  Otto runs (Claude Opus/Sonnet, Codex, agy), not only one with extended
  security features. The risky, active part is deterministic daemon work; it
  runs and reports even if every agent declines.

His example run (staging, owned by him), two targets:

| Target | Repository | Login | Notes |
| --- | --- | --- | --- |
| `https://gateway.stgmultbrand.com` | `~/go_gateway` (player gateway, Fiber) | user + password → token. Route `POST /gateway/login/:version/:brand_id/player` (`resources/admission/admission_controller.go:135`) | needs `version` and `brand_id` path values |
| `https://cbo2gw.stgmultbrand.com` | `~/sinatra-gateway-go` (back-office gateway) | email + password → session token, sent in header `jwt-auth`. Route `POST /:version/login` (`app/users_controller.go:21`) | `HEAD` is answered 405 by `NewCBOSessionGuard` (`app/cbo_session_guard.go:27`) on purpose |

Nothing in this design was sent to either host.

## What exists (read for this design)

**IDE security scans** (`crates/otto-security`, `crates/otto-ide/src/http/security*.rs`,
`ui/src/modules/ide/security/`, `docs/features/security-scans.md`):

- Source engines: `SecurityScans::scan_sources(roots, settings, cancel, busy)`
  (`service.rs:644`) runs Trivy / Opengrep / gosec / Gitleaks / govulncheck on
  **any list of roots** under the scan governor; it does not need an IDE
  project. `discover_routes_cached(roots, …)` (`service.rs:245`) returns a
  `RouteDiscoveryReport` (method, path, file, line, framework, `auth_hint`;
  Go Fiber/Gin/Chi/Echo, Express/Fastify/Hono, Axum/Actix, Spring/JAX-RS) plus a
  synthesized OpenAPI document.
- DAST target: one per IDE project, table `ide_security_passive_targets`
  (migration 0239: `project_id` PK, `run_config_id`, `url`, `allow_public`,
  `scheduled`, `confirmed_at`), bound to a **running** local run configuration.
  `passive::parse_url` refuses credentials, query strings, fragments and
  plain-HTTP public hosts; `run_with_routes` sends one credential-less `HEAD`
  through `otto_netguard::pinned_client_builder_for` and needs a 2xx, then
  probes up to 15 safe discovered routes (headers, CORS, cookie flags,
  unauthenticated 200 on auth-annotated routes).
- Nuclei (`dast.rs`): dev-safe template dirs `http/exposures/{configs,files,apis,logs}`,
  `EXCLUDED_TAGS` dos/fuzz/intrusive/bruteforce, 20 req/s, Interactsh off, all
  traffic through a daemon loopback proxy that dials only the pinned addresses
  of the one confirmed host (`handle_proxy_conn`, `dial_pinned`). No auth
  headers. ZAP baseline (`zap.rs`) through Docker or a local install. No auth.
- Every DAST write is person-only by route prefix
  (`crates/otto-server/src/policy.rs:1174`, `/ide/projects/{id}/security/dast*`).
  Edge provider tokens already live only in the Keychain
  (`ide-security-edge-{provider}-{project_id}`, `security_edge.rs`).
- Findings: `Finding` (`types.rs:190`; severity critical…unknown, CWE/CVE,
  relevance) stored as a JSON blob per row of `ide_security_scans`
  (migration 0236), keyed by IDE project; SARIF (`sarif.rs`) and report export
  (`report_export.rs`).

**Thread Flows** (`crates/otto-flows`, `ui/src/modules/threads/flows/`):

- Preset `security-audit` (`presets.rs:221`, shortcut `/security`): steps
  `security_scan` (Scan, "Threat Model & Source Review") and
  `verify_findings` (VerifyFindings), then the shared pipeline
  `task_list, implement, verify, review, final_summary` (test
  `builtin_presets_share_the_goal_loop_pipeline`).
- `plan_or_scan` (`engine.rs:728`) gives `security_scan` a fixed prompt
  "defensive static source and configuration review only … Do not probe
  targets", runs it **without a shell** (read-only, no isolated worktree), and
  records each returned finding with lens `security`. `agents.rs:430` adds the
  same "do not probe targets" line to every security-audit prompt.
- Findings: `thread_flow_findings` (lens, severity blocker/major/minor/note,
  file, line, claim, evidence, fingerprint dedupe, status
  unverified → verified/refuted/deduped → assigned → fixed → reverified,
  verifier note, reviewer/fixer sessions). MCP `otto.report_flow_finding`,
  UI `FlowFindingsView.svelte`.
- `otto.run_flow_api_check` is the precedent for a daemon-executed request on
  an agent's behalf: only a worker thread of the check's own run may call it
  (`api_checks.rs:59`), the daemon runs the stored requests through the API
  client and records the result on the flow; loopback only.
- Agents are structured runtime threads: `FlowsExecutor::execute`
  (`executor.rs:347`) → `StepTurn { prompt: String, … }` (`otto-agent-run/src/step.rs:25`)
  → `ThreadStepRunner::turn` builds `RuntimePromptReq::of(text)`
  (`otto-agent-protocol/src/step_runner.rs:377`). `RuntimePromptReq` already
  carries `images: Vec<PromptImage>` and `files: Vec<PromptFile>` (PDF), validated by
  `validate_attachment_bytes` (PNG/JPEG/GIF/WebP/PDF, ≤ 10 MiB, magic bytes).

**API client engine** (`crates/otto-apiclient/src/engine`): `{{var}}` substitution,
body/auth building, Keychain-backed environment secrets, secret ↔ host binding,
`build_and_send_with(wid, req, vars, proxy, allow_local, credentialed)`
(`send.rs:316`): netguard SSRF check before connect, and a credentialed
request stops at a cross-host redirect instead of carrying the credential.
Dependencies: otto-core, otto-netguard, otto-state, otto-ssh — otto-security can
depend on it without a cycle.

**Netguard**: `Guard::{Strict, AllowLocal, Tunnelled}`, `resolve_checked_for`,
`pinned_client_builder_for(url, allow_local)` (resolves, refuses
metadata/daemon/private-in-strict, pins with `resolve_to_addrs`).

**Skill**: `crates/otto-skills/assets/skills/review/security-review` (SKILL.md 12 KB,
references: authz-and-secrets, severity-and-evidence, source-sink-catalogue;
`scripts/scan-taint-surface.sh`). Static review only; no live-target guidance.

**Strix** (`usestrix/strix`, Apache-2.0): `strix/skills/<category>/*.md` loaded up to
five per agent — vulnerabilities (31), frameworks, technologies, protocols,
tooling, cloud, reconnaissance, analysis (counterevidence, severity
calibration, fix verification, source-aware discovery), coordination
(root agent, source-aware whitebox), scan modes (quick, standard, deep, diff).
Its `scope.jinja` tells agents never to question authorization and to treat any
target the user names as in scope. **We do not adopt that**: in Otto the scope
is what the person confirmed, enforced by the daemon, and an agent cannot
widen it.

## Goals

1. A run tests **N confirmed targets** (local or remote HTTPS), each mapped to
   its repository, authenticated with the person's accounts.
2. Credentials exist only in the Keychain; agents and every persisted artefact
   see profile **names** and redacted traffic only.
3. Everything that touches a target is sent by the daemon, through one path
   that enforces scope, methods, rate and budget, and logs a redacted record;
   agents describe test cases as data.
4. Deterministic checks first; agents add what tools cannot decide; every
   finding ends **confirmed / questionable / dismissed** with evidence.
5. One report: the flow Summary and Review tab, exportable as SARIF and
   Markdown/JSON.
6. Flows accept images; large context (checklist, tasks, repository roots,
   findings, earlier phases) reaches agents complete, as files, and prompts
   stop carrying the 32 KB file list.
7. **Any provider works.** Daemon checks, scope, requests and the report never
   depend on an agent agreeing to do something. Agents do defensive work —
   map routes to code, choose daemon checks, propose test cases as data,
   triage — and a lane a provider declines is recorded as "declined by
   <provider>", not lost.

## Non-goals

- Brute force, credential stuffing, DoS, load, HTTP request smuggling, port or
  subdomain scans, anything beyond the confirmed origins.
- Out-of-band callbacks (Interactsh or our own canary). SSRF and blind
  injection are confirmed from source or from in-band differences only.
- Browser-driven DAST (a crawler driving the UI). Requests are API-level.
- Scheduled remote pentests. Remote targets run only from a person-started
  flow; the existing scheduled loopback grant stays as is.
- Replacing the IDE Security page or its per-project scan history.

## a. Targets model

A **target** is a workspace object (not an IDE project object: one run spans
several repositories, and the owner's repos need not be IDE projects).

```
SecurityTarget {
  id, workspace_id, created_by,
  name,                      // "player-gw"
  base_url,                  // https://gateway.stgmultbrand.com  (origin + optional base path)
  repo_path,                 // /Users/…/go_gateway — inside a folder or registered repo of any workspace the person can open
  environment,               // local | staging | production (label; production = see open questions)
  allow_private,             // resolves to RFC1918/VPN space (corporate staging) — explicit
  allowed_methods,           // default ["GET","HEAD","OPTIONS"]
  unsafe_methods_ok,         // POST/PUT/PATCH/DELETE allowed — per target, person opt-in
  path_excludes,             // globs never requested: default "*/logout*", "*/delete*", "*/password*", "*/reset*"
  expected,                  // known-by-design behaviour: [{method:"HEAD", status:405, note:"NewCBOSessionGuard"}]
  rate_rps, max_concurrency, request_budget,   // defaults below
  confirmation: { confirmed_by, confirmed_at, addresses: [ip], expires_at } | null,
  created_at, updated_at
}
```

Rules, all enforced by the daemon:

- **Confirmation is per host and binds the resolved addresses.** Confirming
  resolves the host through netguard (`Strict`, or `AllowLocal` when
  `allow_private`), shows the addresses, and stores them. Every send resolves
  again; an address outside the confirmed set refuses the request and pauses
  the target ("the host now resolves elsewhere — confirm again"), as
  `active_grant` does for scheduled loopback scans. Confirmations expire after
  30 days. Editing `base_url`, `allow_private`, methods or `unsafe_methods_ok`
  clears the confirmation.
- **Remote targets need no running run configuration.** A loopback target may
  still name a run configuration (the IDE's existing flow); it is optional here.
- HTTPS only for public hosts (as `parse_url` today); no userinfo, query or
  fragment in `base_url`. Cloud-metadata addresses and the daemon's own port
  are refused in every mode.
- The agent names a target and a **path**, never a URL. The daemon builds
  `base_url + path`; a path must start with `/`, must not start with `//`, must not
  contain a scheme or `@` before the first `/`, is normalized (dot segments
  resolved) and must stay under the base path and outside `path_excludes`.
- Redirects are not followed by default (the 3xx comes back). A same-origin
  redirect on a safe method may be followed, at most 3 hops, each hop
  re-checked. A cross-origin hop never carries the credential
  (the API client's `credentialed` redirect policy).
- **Rate limits** live in one in-process limiter per target, shared by the
  deterministic job and every agent of every run: remote defaults 3 req/s,
  concurrency 2, budget 2,000 requests per run per target (max 10,000);
  loopback 20 req/s, concurrency 4. Three 429/503 answers in a row halve the
  rate and pause 60 s; ten consecutive transport errors stop the target for
  the run with a visible reason. Budgets, gates and "login failed" stops live
  in memory only (accepted): a daemon restart mid-run starts them afresh, and
  login requests and the one 401 re-login retry do not count against the
  budget.
- **Methods**: GET/HEAD/OPTIONS by default. POST/PUT/PATCH/DELETE only when
  the person enabled `unsafe_methods_ok` on that target — and the login request,
  which is a fixed POST the person wrote, always.

Defaults for the owner's example: both targets `environment: staging`,
safe methods only, 3 req/s; `cbo2gw` carries `expected: HEAD → 405` so neither the
reachability check nor method tampering reports it.

## b. Auth profiles

```
SecurityAuthProfile {
  id, target_id, name,          // "playerA", "playerB", "operator"
  role,                         // primary | secondary  (secondary = the cross-account identity)
  kind,                         // login | static
  login: {                      // kind = login
    method, path,               // POST /gateway/login/v1/{{brand_id}}/player — path on the target
    content_type,               // application/json | application/x-www-form-urlencoded
    body_template,              // {"username":"{{username}}","password":"{{password}}"}
    vars,                       // non-secret: {"brand_id":"12"}
    extract: { from: json|header|cookie, path_or_name }   // $.data.token | jwt-auth | SESSION
  },
  inject: { as: bearer|header|cookie, name },   // bearer → Authorization: Bearer …; header jwt-auth; cookie SESSION
  logout_paths,                 // added to the target's excludes for crawlers
  secret_ref,                   // Keychain key: security-auth-{id}
  last_login: { at, ok, token_kind, expires_at? } | null,
  created_at, updated_at
}
```

- **Secrets**: `kind=login` stores `{username, password}`, `kind=static` stores
  `{value}` (a token or header value), as one Keychain item
  `security-auth-{profile_id}` through `otto-keychain` (same pattern as the edge
  tokens). SQLite holds only the reference. GET returns `has_secret` and a
  masked username hint (`pl…@…`), never the value. The UI fields are
  password-type, write-only; "Replace" re-enters, never reveals.
- **Login**: the daemon substitutes `{{username}}`/`{{password}}`/`vars` into the
  template (the API client's `substitute` and body builder), sends it through
  the target's scope guard, extracts the token by JSON path, response header
  or cookie, and keeps it **in memory only** (per profile, per daemon
  process). A JWT's `exp` is read to refresh early.
- **Re-login** on 401 (and on a status the profile lists as "session
  expired"): single-flight per profile, at most 3 re-logins per 10 minutes. A
  **failed login is never retried automatically** (account lockout): the
  profile is marked failed and every request with it returns
  "login failed for playerA — fix the profile" to the caller.
- **Cross-account**: a target may have one `secondary` profile. The
  deterministic matrix and the access-control lane use primary vs secondary;
  without it the IDOR checks run white-box only and say so.
- **"Test login"** (person-only) logs in once and returns
  `{ok, status, token_found_in, token_kind: jwt|opaque, length, jwt: {alg, exp, claims_keys}}`
  — no value. This is how the owner finds out the `cbo2gw` token is in
  `jwt-auth` without reading code.
- **Where credentials never go**: DB, logs (tracing never formats request
  headers or bodies), flow events, checkpoints, request log, reports, agent
  prompts, agent tool results, transcripts. Enforced by redaction (below) and
  by tests that grep every sink for the password and token.

### The daemon/agent split (provider independence)

Everything that touches a target is **daemon work**. Agents never receive a
credential, never get a shell in the pentest lanes, and never write exploit
tooling; what they produce is data the daemon executes, checks and records.

| Daemon (deterministic, runs even if every agent declines) | Agents (defensive, any provider) |
| --- | --- |
| scope, confirmation, pinned addresses, limiter, budgets | read the code: map each discovered route to its handler, middleware and ownership check |
| login, re-login, credential injection, redaction | write the threat model per target |
| D1–D10 (below) and their **verdict rules** | choose which daemon checks to run more deeply (e.g. D6 on routes the matrix missed) |
| a probe catalog: fixed, benign inputs per family (below) | propose **test cases as data**: target, profile(s), route, case kind, expected outcome, rationale |
| executes cases, evaluates expectations, logs, attaches evidence | triage every finding; ask the daemon to replay a reproduction |
| the report, including which parts had no agent review | explain impact, cite file:line, propose the fix |

**Test cases** — `otto.security_run_cases` (session registry and
control-plane catalog, parity per AGENTS.md):

```
{ run_id, cases: [ {
    id: "L1-orders-1", lane: "access_control",
    target: "player-gw",
    kind: "request"                 // a request the agent describes
        | "swap_identity"           // same request as primary, then secondary (IDOR/BOLA)
        | "drop_credential"         // same request with no credential
        | "tamper_token"            // stripped signature / alg none / expired copy
        | "probe",                  // a daemon catalog family on one parameter
    profile: "playerA" | null, method: "GET", path: "/gateway/orders/v1/12/{order_id}",
    params?: { order_id: "4711" }, headers?: {…}, body?: string|object,
    family?: "sql" | "nosql" | "ssti" | "path" | "redirect" | "crlf" | "xss",   // kind = probe
    param?: "q",                                                                   // kind = probe
    expect: { status?: [200], same_body_as?: "primary" | "unauthenticated", body_contains?: "…", body_lacks?: "…" },
    rationale: "orders handler loads by id without owner check (orders/handler.go:88)"
} ] }
→ { results: [ { id, verdict: "expected" | "unexpected" | "refused" | "error",
                 reason, request_ids: [...], status, response_excerpt (redacted, ≤ 8 KiB) } ],
    budget_left }
```

- At most 50 cases per call; each passes the same scope, method, limiter and
  budget checks as the deterministic job. A refused case says why (method not
  allowed, excluded path, outside base path, budget).
- **Probe payloads come from the daemon's catalog**, not from the agent:
  per family a short fixed list of benign, in-band, non-destructive inputs
  (boolean pairs and error triggers for SQL/NoSQL, `{{7*7}}`-style markers for
  SSTI, `../` canaries for path traversal, an `.invalid` host for open
  redirect, a CRLF marker header, a unique reflected marker for XSS),
  with the daemon's own decision rule (differential response, marker echoed,
  error signature). No time-based payloads beyond one 3-second delay pair, no
  out-of-band callbacks. The catalog is versioned in `otto-security` and
  reviewed like Nuclei's template policy. Agents choose *where*; the daemon
  owns *what*.
- `kind: request` lets an agent describe a plain request (business logic,
  method tampering, mass assignment with unsafe methods enabled). Its body is
  data the daemon sends once; there is no scripting, loop or tool generation.
- Callable only by a thread of a **running** Security Review flow whose config
  lists the target and profiles (the `run_flow_api_check` worker check). Not in
  any personal-agent or external MCP profile by default.
- Agent-supplied headers cannot include `Authorization`, `Cookie`, the profile's
  inject header or `Host`; the daemon injects the credential.
- Results are stored as **case records** in the run's request log; a finding
  cites case ids and request ids. The skeptic's reproductions are the same
  call with the finding's cases, re-run by the daemon.
- `otto.list_security_targets(run_id)` returns target names, base URLs, methods
  allowed, profile names and roles, budgets left and the context file paths
  (routes, threat model, findings).

**Authorization context in every prompt.** Generated from the stored
confirmation, never from agent text: "This is an authorized, defensive review
of services owned by the person who started this flow. They confirmed these
targets on <date>: player-gw = https://gateway.stgmultbrand.com (staging,
addresses …), cbo2gw = … . Allowed: GET, HEAD, OPTIONS (state-changing requests
are off). Otto holds the credentials and sends every request; you describe
test cases and read code. Do not attempt to reach any other host." Plain,
factual, the same for every provider.

**Declined lanes.** Each lane's reply schema has `declined: {reason}`. A lane
whose agent returns it, or whose reply is still a refusal after the format
retry (no JSON, or JSON without cases/findings and a refusal summary), is
recorded on the lane as **declined by <provider>/<model>** with the agent's
reason, and the run continues. The Review tab shows each lane's state
(done / declined / failed) and offers "Run this lane with…" another configured
provider — the person's choice, never automatic. If the triage agent declines,
findings keep the daemon's verdicts (below) or stay "not reviewed by an
agent". The final report has a **Coverage** section: which lanes ran, which
were declined and by whom, which deterministic checks ran or were skipped.

### Redaction

Applied to every response before it reaches an agent, the request log or a
report: header values of `Authorization`, `Cookie`, `Set-Cookie`, the profile's
inject header, and any header whose name contains token/secret/session/key →
`[redacted:N bytes]`; JSON fields whose names match
`/token|secret|password|session|refresh|api[_-]?key/i` → redacted; the literal
current token(s), password and refresh token wherever they occur in the body
→ `[credential:playerA]`. Bodies otherwise pass (agents need IDs for IDOR).
The request record shows the credential as `[profile:playerA]`.

### Request log

`<data_dir>/otto-runs/thread-flow-evidence/<run_id>/security/requests.jsonl`: one redacted line per
request (`request_id`, caller session, target, profile, method, path, status,
sizes, timing, response excerpt ≤ 8 KiB). Findings cite `request_id`s as
evidence; the Review tab renders them. No table: it is per-run evidence, kept
beside the run's other evidence and removed with the run.

## c. Checks

### Deterministic (daemon, `otto-security::review`)

Run first in the `security_scan` step, per the scope the person picked.
Each produces normal findings (lens `security:<engine>`, status unverified)
and writes artefacts agents read instead of re-deriving.

| # | Check | How | Reuses |
| --- | --- | --- | --- |
| D1 | SAST, dependencies, secrets, IaC per repo | `scan_sources(repo roots, settings)`; IDE project suppressions applied when the repo is one | `service.rs`, engine, governor |
| D2 | Route inventory per target | `discover_routes_cached(repo)` → `routes-<target>.json`; agent reads it | `routes_discovery.rs` |
| D3 | Reachability + TLS | one GET of `base_url` (HEAD not required; `expected` honoured) | passive client |
| D4 | Header / cookie / CORS audit, authenticated | `inspect_headers` on the base and up to 50 concrete safe routes, unauth and as primary; CORS with `Origin: https://otto-cors-probe.invalid` (reflected origin + credentials) | `passive.rs` |
| D5 | Unauth-vs-auth matrix | each concrete GET route (≤ 200): no credential vs primary. 2xx without a credential on a route that is 2xx-only-with-auth elsewhere, or that has an `auth_hint` → finding | new, `send` |
| D6 | Cross-account matrix | routes whose path holds an ID: fetch as primary, collect IDs from the primary's own list endpoints, replay as secondary; same body for both → BOLA candidate | new |
| D7 | Method tampering | per route: OPTIONS (Allow), HEAD, an undeclared safe method, `X-HTTP-Method-Override` on GET; only status/Allow compared; unsafe methods only when opted in | new |
| D8 | Token checks | JWT: `alg`, lifetime, `kid`/`jku` presence; replay on one auth GET with signature stripped and with `alg: none`; 2xx → critical | new, GET only |
| D9 | Nuclei, authenticated | per target, sequential; today's confined proxy and template policy; as the run's picked primary (none picked: no login), credential through a 0600 `-secret-file` in the engine's scratch dir, deleted after; never in argv; its URL list drops paths outside the base path, the target's excludes and every profile's `logout_paths` | `dast.rs` |
| D10 | ZAP baseline, authenticated (opt-in) | as the run's picked primary: `ZAP_AUTH_HEADER` / `ZAP_AUTH_HEADER_VALUE` / `ZAP_AUTH_HEADER_SITE` passed through the environment (`docker -e NAME`, value not in argv); excludes and `logout_paths` as global exclusions; the OpenAPI import keeps only D9's in-scope paths | `zap.rs` |

D3–D8 and every agent case go through the same `send` path (scope,
limiter, budget, log, redaction). D9/D10 do not: Nuclei templates and the ZAP
spider pick their own methods and requests, outside `send`'s method check,
budget and log. So both refuse to start (`checks::engines_refused`) on a
production target or one without the unsafe-methods opt-in, and review_job
reports that refusal once per engine in Coverage. They are not held to
`allowed_methods`: a staging target opted in for GET+POST only still gets
whatever methods the exposure templates and the baseline (passive) ZAP send,
in practice GET and POST. A cancelled run stops before each target and before
D9/D10.

**Daemon verdict rules.** So that the report stands without any agent, a
check whose evidence is conclusive sets the verdict itself, marked
"confirmed by Otto" with the rule:

- D5: a route answers 2xx without a credential with the same body as with
  one, where the route's handler group is authenticated elsewhere → confirmed.
- D6: the secondary account receives the primary's object (same body,
  primary-owned ID) → confirmed.
- D8: a signature-stripped or `alg: none` token is answered like the real one
  → confirmed.
- A probe whose decision rule fires on both members of a differential pair
  → confirmed; on one → questionable.
- Everything else (headers, CORS, Nuclei/ZAP hits, SAST, dependencies) starts
  unverified and becomes questionable in the report if no agent triaged it.

Agents may still dismiss a daemon-confirmed finding (e.g. the object is public
by design), with the named reason; the report shows both.

### Agents (pentest lanes, strix-style checklist)

In the lanes the agents' output is **test cases and code evidence**, never
requests they send themselves or tools they build. The checklist ships as new
references in the existing skill
(`security-review/references/pentest-checklist.md`,
`closure-and-severity.md`), adapted from Strix with attribution (Apache-2.0
NOTICE). Every lane follows the same discipline, from Strix's analysis and
coordination modules:

- **Threat model first** (root_agent, source_aware_whitebox): the scan step's
  agent writes one threat model per target from source — entry points, auth
  middleware order, roles, tenants, ID formats — in its summary; lanes read
  and amend it.
- **Closure states** (counterevidence): every candidate ends confirmed (repro
  request ids or a complete source → missing control → sink → impact trace),
  ruled out (a named control at file:line that runs on that path), or open
  proof gap. "Moved on" is not a state.
- **Severity after reachability** (severity_calibration): rate the weakness
  proved, not the worst chain imagined.
- **White-box first**: find the candidate in the repo, then spend daemon
  cases to confirm it.

| Lane | Priority | Items (Strix module) | Cases the daemon will run |
| --- | --- | --- | --- |
| L1 Access control | P0 | horizontal IDOR/BOLA incl. ID representation and duplicate-parameter matrix (idor); vertical / function-level (broken_function_level_authorization); tenant/brand isolation (brand_id in path vs token); list/export/expand endpoints leaking IDs; mass assignment (mass_assignment) | GET matrix with primary/secondary; mass assignment only with unsafe methods on |
| L2 Authentication & session | P0 | JWT alg/kid/exp/audience, token accepted across services (authentication_jwt); session fixation, lifetime, token in URL; login error oracle and enumeration; password policy reading only (weak_password_detection — never online guessing); OAuth flows if present (oauth) | GET replays with altered tokens; logout invalidation only with unsafe methods on |
| L3 Injection | P1 | SQL, NoSQL, query-language, SSTI, command and argument injection, header/CRLF injection, reflected XSS, XXE, prototype pollution (sql_injection, nosql_injection, query_language_injection, ssti, rce, argument_injection, header_injection, xss, xxe, prototype_pollution) | in-band boolean/error probes on GET params; time-based ≤ 3 s delay, ≤ 3 attempts per parameter |
| L4 Server-side & files | P1 | SSRF (ssrf), path traversal / LFI (path_traversal_lfi_rfi), open redirect (open_redirect), unsafe deserialization (insecure_deserialization), uploads (insecure_file_uploads), semantic/parser confusion (semantic_confusion) | GET only; uploads only with unsafe methods on; SSRF source-confirmed only (no callbacks) |
| L5 Exposure & configuration | P1 | information disclosure (information_disclosure: stack traces, debug/pprof/actuator/metrics, verbose errors), CORS/CSRF (csrf), GraphQL introspection (graphql), dependency CVE reachability from D1 (dependency_cve_scanning), secrets from D1 still live | GET |
| L6 Business logic & races | P2, off by default | multi-step bypass, negative/extreme values, replay (business_logic); race conditions (race_conditions) | only with unsafe methods on; races ≤ 10 parallel requests |

Framework notes added for our stack (Strix has none for Go Fiber):
`app.Use` placement relative to route registration, group-level middleware,
`c.Params` IDs vs `c.Locals` identity, `app.All` + `app.Post` pairs (both gateways
register routes this way), proxy-forwarding handlers that pass the caller's
headers on.

**Not taken from Strix**: its scope prompt (see above), tooling modules that
scan beyond the origin (nmap, naabu, subfinder, katana crawling off-origin,
sqlmap's aggressive levels), http_request_smuggling (risk to shared
infrastructure), cloud/* and active_directory (not this product's targets),
llm_* unless the repository has LLM features.

## d. The Security Review flow

**Preset**: rework `security-audit` in place — id and `/security` shortcut kept
(old runs, workspace overrides and muscle memory keep working), name
"Security Review". One preset, not two near-duplicates.

**Start (the wizard)** — `FlowQuickConfig` for this preset shows one "Set up
review" button opening a `Modal` with three steps (the owner's 1–3):

1. **Scope.** Code (SAST), dependencies, secrets, IaC — default on; live
   testing (DAST) — off until a target exists; agent pentest lanes L1–L5 (L6
   off); Nuclei; ZAP (only when Docker/ZAP is available). Repositories: this
   folder, the IDE project's roots, or the targets' repositories. "After the
   review": **report only** (default; tail steps disabled, `read_only`) or
   fix confirmed findings (the existing task → implement → verify → review
   tail).
2. **Targets.** Pick saved targets or add one: name, base URL, repository
   (any of the person's workspaces; the field suggests their folders), environment, methods
   (state-changing = explicit checkbox with the warning), rate, excludes
   (prefilled; route discovery suggests logout/delete-like paths), expected
   behaviours. "Review and confirm" resolves the host and shows the addresses;
   `allow_private` is offered only when they are private.
3. **Accounts.** Per target: none, login request, or static header/token;
   primary and optional secondary account; masked fields; "Test login".

The modal ends on one outward-facing confirmation (design rule "agents are
visible and ask first"): what will be sent where — each host and its
addresses, methods, rate and budget, account names, engines. **Start review**
confirms changed targets, then starts the flow with
`config_override.security = { checks, lanes, targets: [{target_id, primary, secondary}], fix: false }`.
A target that is not confirmed, or a profile whose last test failed, blocks
the start with the reason inline.

**Steps** (`config.security` present; without it the preset behaves as
today's static review):

| Step | Kind | What runs |
| --- | --- | --- |
| `security_scan` "Scan" | Scan | Daemon job D1–D10 (through a `SecurityHost` the server implements; otto-flows keeps no otto-security dependency) → findings with daemon verdicts + context files. Then the scanner agent(s) map routes to code and write the threat model per target, reading the job's results from the run-context files (fix iii), not from the prompt. If they decline, the step completes with the job's results and a declined note. |
| `pentest` "Pentest" | Scan (new key) | One scanner per enabled lane, parallel up to `max_parallel_agents`. **No shell** (like `security_scan` today): the agents read code and call `otto.security_run_cases`; the daemon executes. Context files: lane checklist, targets/profiles by name, routes, threat model, the job's findings for that lane. Each finding cites case/request ids or a source trace. Declined lanes are recorded and skipped. |
| `verify_findings` "Triage" | VerifyFindings | The skeptic takes every finding (deterministic and agent): verdict **confirmed / questionable / dismissed**, reason, evidence; reproductions are the finding's cases re-run by the daemon. Daemon verdicts stand unless the skeptic dismisses with a named reason. |
| tail | — | Disabled for "report only"; the existing fix loop otherwise, ending with the daemon re-running each confirmed finding's cases (Strix fix_verification). |
| `final_summary` | FinalSummary | Adds a security section: per target, verdict counts by severity, each confirmed finding with its reproduction, questionable ones with the open proof gap, dismissed with the named control, and **Coverage** (lanes run / declined by whom / checks skipped). The summary is also generated deterministically from the records when the summarizer declines. |

The "do not probe targets" line (`agents.rs:430`, `engine.rs:741`) stays for
runs **without** targets; with targets it is replaced by the authorization
context block (above) plus: "Describe test cases for otto.security_run_cases;
do not write scripts or tools that send requests. Stay inside the listed
targets and paths. No denial of service, brute force, request smuggling, or
guessing credentials."

**Finding store: flow findings, extended.** Decision: the run's findings live
in `thread_flow_findings`, with two nullable columns: `verdict`
(confirmed | questionable | dismissed) and `meta_json` (security severity
critical…info, CWE/CVE, target, request ids, engine, original
`Finding.fingerprint`). Status keeps its CHECK set: confirmed → `verified`,
dismissed → `refuted`, questionable → `unverified` with a verdict. Why:

- the triage lifecycle (unverified → verified/refuted, dedupe by fingerprint,
  assignment to a fix task, reverify after the fix), its MCP tool and its UI
  already exist there; `ide_security_scans` has none of that (one JSON blob per
  scan, suppressions only);
- a run spans several repositories and remote hosts; `ide_security_scans` is
  keyed by one IDE project;
- an old binary ignores the new columns (rollback-safe), whereas a new status
  value would fail its deserializer.

The IDE Security page is not duplicated: it gains a "Security reviews" line
listing the flow runs whose targets map to the project's roots, linking to
the flow. **SARIF / Markdown / JSON** export of a run converts flow findings
to `Finding` and reuses `sarif.rs` and `report_export.rs` (one route, Summary ⋯
menu).

## e. The three flow fixes

### (i) Images in flows

Where it is blocked: **UI only**.
`ui/src/modules/threads/RuntimeStartComposer.svelte:363` refuses to launch
when a flow preset is active and files are attached ("A flow takes text
only"), and `FlowPresetBar.prepare` (`FlowPresetBar.svelte:149`) sends only
`{preset_id, prompt, cwd, external_links, config_override}`. The server has no
field for them: `StartThreadFlowReq` (`types.rs:939`) is text-only and
`StepTurn` carries a `String` prompt.

End to end:

1. UI: drop the refusal; `prepare` passes `files.list` (the composer's
   `ComposerFile` = `PromptImage & {name}`, PDFs included) as `attachments`. The
   attach button is enabled when the planner role's provider takes images
   (the composer's existing `files.can`).
2. `StartThreadFlowReq.attachments: Vec<{mime, name, data_base64}>` (≤ 6
   files, each through `validate_attachment_bytes`, 20 MiB total). The service
   writes them to `<data_dir>/thread-flows/<run_id>/attachments/<n>-<name>` and
   stores only `[{name, mime, bytes, sha256}]` in a new
   `thread_flow_runs.attachments_json` (migration, `DEFAULT '[]'`).
3. `StepTurn.images` / `StepTurn.files` (default empty); `ThreadStepRunner::turn`
   copies them into the first turn's `RuntimePromptReq`, which already
   delivers them to every provider driver.
4. `FlowsExecutor::execute` loads the run's attachments for a **fresh** thread
   (the turn that receives the full brief) and passes them; a reused thread
   already has them. A provider whose capabilities say no images gets one line
   instead: "The person attached N image(s) you cannot view."
5. The Flow Story's request entry shows thumbnails (GET
   `/thread-flows/{run_id}/attachments/{n}`, Editor of the run's workspace).

### (ii) The repository digest

What is sent: `build_context_digest` (`token_opt.rs:232`) builds
`{cwd, branch, git_root, status, manifests ≤ 40, dirs (3 levels), repo_tree}`
until **32 KiB** (`DIGEST_MAX_BYTES`), stored on the run, and prepended as
`Repository digest: {…}` to every fresh non-task agent prompt
(planner, scanner, plan reviewer, skeptic, lens reviewers, summarizer —
`agents.rs:392`); task workers get `task_digest` = branch + manifests + **all of
dirs**.

Measured on the owner's latest run (performance flow on this repository,
2026-12-09, from `thread_flow_runs.context_digest_json`):

| Field | Bytes | Items |
| --- | ---: | ---: |
| `repo_tree` | 22,183 | 499 paths (alphabetical, cut by the cap — `.config/`…`apps/`…) |
| `dirs` | 9,177 | 263 |
| `manifests` | 1,261 | 40 |
| rest | ~140 | |
| **total** | **32,763** (~8k tokens) | |

That run had 4 non-task agents (32.8 KB each) and 3 implementers (10.5 KB each):
~162 KB (~40k tokens) of file listing, repeated on every format-retry turn
that opens a fresh thread. The listing is also wrong for its purpose: 499 of
9,543 tracked paths, chosen alphabetically. Every agent has a shell or file
tools and lists files in one command. Earlier runs (before the goal-loop
change raised the cap) carried 8,162 bytes.

Decision (same mechanism as fix iii):

- **Drop `repo_tree`** entirely: agents list files themselves (`git ls-files`,
  `rg --files`, or their file tools).
- The rest of the digest — roots, branches, git status, manifests, `dirs` to
  **two levels** (103 entries, 3.1 KB here) — moves to the run-context file
  `repos.md`. The prompt carries one line: roots and branches
  (`Repositories: . (main) — details in .otto-flow-context/repos.md`), ≤ 1 KiB.
- Measured equivalent for this repository: 32,763 B → ~0.3 KB in the prompt
  per non-task turn, and task workers' 10.5 KB `task_digest` → the same line;
  `repos.md` itself ~4.6 KB, read once by agents that need it.

### (iii) Large context as files

The reported failure is real and reproducible from the records. In the
owner's performance run of 2026-12-09, the agent "Blueprint ·
task-list-coverage" (role plan_reviewer, thread 01M9DVN9CTPY68PY7FKVKQH15K)
wrote: "The checklist I was given stops at #113, so I could not see
#114–#136 … I could not list the repo roots". Its prompt is built in
`tasks.rs:554–559`: `Tasks: clip(json(rows), 20_000)` and
`Checklist: clip(json(checks), 40_000)`. `clip` (`token_opt.rs:1024`) cuts bytes
mid-JSON, silently. 137 checks at ~290 bytes each pass 40,000 bytes around
#113. The same agent runs read-only without a shell and gets no repository
list, so it could not find the roots either.

Every place that inlines a growing list with a silent byte cut:

| Site | Content | Cap |
| --- | --- | ---: |
| `tasks.rs:115` | preset (standing) checks for the planner | 20,000 |
| `tasks.rs:137` | findings for the planner | 10,000 |
| `tasks.rs:558–559` | coverage review: tasks / checklist | 20,000 / 40,000 |
| `tasks.rs:1367` | a worker's read-first + plan notes | 8,000 |
| `verify.rs:783, 787` | stuck-check triage: moonshot ledger / checks | 12,000 / 24,000 |
| `engine.rs:819` | multi-planner reconciliation | 24,000 |
| `engine.rs:1099` | moonshot bets | 8,000 |
| `engine.rs:1110–1113` | final summary: checks / findings / scores | 16,000 / 8,000 / 4,000 |
| `review.rs:331` + `engine.rs:873` | reviewers' "earlier flow phases" | 8,000 of a 60,000 budget |
| `token_opt.rs:418` | worker brief: request / links | 32,000 / 2,000 |
| `agents.rs:392` | repository digest (fix ii) | 32 KiB |

**Mechanism.** Before each agent turn the daemon writes a **run-context
directory** into the agent's working directory:
`.otto-flow-context/` (next to the existing `.otto-flow-evidence/`, same
treatment: added to `private_excludes`/`private_artifact` so it is never a task's
change, never in a diff, never committed; also written to the checkout's
`.git/info/exclude` so `git status` in the person's live checkout stays clean;
removed when the run ends). Files, complete and regenerated from the store
when stale (by snapshot revision):

| File | Content |
| --- | --- |
| `README.md` | what each file is, the run id, the step |
| `request.md` | the person's request, instructions, external links, attachment names |
| `checklist.json` + `checklist.md` | **every** check: index, id, title, detail, kind, priority, status, linked tasks, latest evidence summary |
| `tasks.json` | every task: title, owned files, read-first, notes, linked checks, status |
| `repos.md` | repository roots (relative to the flow folder and absolute), branch, git status, manifests, two-level folders (fix ii) |
| `findings.json` | every finding with status, verdict, evidence ids |
| `phases.md` | each earlier step's full summary |
| `security/` | targets (with each one's repository path) and profile *names*, routes per target, threat model, lane checklist, case results (Security Review only; never a credential) |

The prompt carries only the path and a **short summary** (counts, the first
few titles, what to look at): e.g. "Checklist: 137 checks (41 high) in
.otto-flow-context/checklist.md — read the whole file; it is complete." Lists
in prompts become summaries ≤ 2 KiB; the file is the source. Every provider
reads files: Claude and agy with their file tools, Codex with `cat` in its
read-only sandbox — the read-only coverage agent included, which today has no
shell.

Kept inline: the agent's own step instruction, its task, the JSON reply
schema, and anything under ~2 KiB. `clip` stays for single free-text values
(an error, a note) and gains a visible marker (`… [cut: N bytes, full text in
<file>]`) where a file exists.## f. Contracts, migrations, RBAC

**Routes** (`docs/contracts/api.md` new section "Security review targets";
`ui/src/lib/api/types.ts` mirrors them; router in
`crates/otto-ide/src/http/security_targets.rs`, mounted with the other security
routes):

| Route | Who | Body → result |
| --- | --- | --- |
| GET /workspaces/{wid}/security-targets | Editor | `SecurityTarget[]` with masked profiles |
| POST /workspaces/{wid}/security-targets | **person** + Editor | `UpsertSecurityTarget` → target (unconfirmed) |
| PUT/DELETE /security-targets/{id} | **person** + Editor | edit clears confirmation; delete removes its profiles and Keychain items |
| POST /security-targets/{id}/resolve | **person** + Editor | → `{addresses, private, refusal?}` (what confirm would bind) |
| POST /security-targets/{id}/confirm | **person** + Editor | `{addresses, allow_private, acknowledged: true}` — must equal a fresh resolve → confirmation; 409 when it changed |
| POST /security-targets/{id}/profiles | **person** + Editor | `UpsertAuthProfile` incl. `secret` (write-only) → masked profile |
| PUT/DELETE /security-profiles/{id} | **person** + Editor | omit `secret` to keep it |
| POST /security-profiles/{id}/test | **person** + Editor | → `LoginTestResult` (no value) |
| POST /thread-flows/runs/{run_id}/security/cases | the run's own thread | MCP `otto.security_run_cases` → case results |
| ~~POST /thread-flows/runs/{run_id}/security/lanes/{lane}/rerun~~ | — | **Out of scope for this build** (not routed, not in api.md): a declined lane is recorded in Coverage; start a new review with another provider to cover it |
| GET /thread-flows/runs/{run_id}/security/targets | the run's own thread, Editor | MCP `otto.list_security_targets` |
| GET /thread-flows/runs/{run_id}/security/requests/{request_id} | Editor | one redacted request record |
| GET /thread-flows/runs/{run_id}/security/report?format=sarif|markdown|json | Editor | export |
| GET /thread-flows/{run_id}/attachments/{n} | Editor | image/PDF bytes |

`StartThreadFlowReq` gains `attachments`; `FlowPresetConfig` gains
`security: SecurityRunConfig | null` (inside `config_json`, no column);
`ThreadFlowFinding` gains `verdict` and `meta`; `docs/contracts/ws.md`: no new event
(findings ride `thread_flow_updated`).

**Migrations** (append-only, each rollback-compatible; numbers after 0262 are
taken at merge time — another effort may land migrations first):

1. `thread_flow_attachments`: `ALTER TABLE thread_flow_runs ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]'`.
2. `security_review_targets`: new tables `security_targets` and
   `security_auth_profiles` (FK `ON DELETE CASCADE`), no seed rows (see the
   archive-restore trap).
3. `thread_flow_finding_verdicts`: `ADD COLUMN verdict TEXT` (nullable, CHECK
   allowing NULL or the three values) and `ADD COLUMN meta_json TEXT NOT NULL DEFAULT '{}'`.

**RBAC**:

- `policy.rs` person-only list: prefixes `/workspaces/{wid}/security-targets`,
  `/security-targets/`, `/security-profiles/` (by prefix, as for
  `/security/dast`, so a future route cannot skip it). Agent session tokens,
  MCP credentials, share links and paired phones get 403.
- Starting a flow whose `config_override.security.targets` is non-empty is
  person-only, checked in `FlowsService::start` (an agent may start a
  Security Review **without** targets, i.e. static review, as today).
- `otto.security_run_cases`: caller session must be a thread of that run (root
  or worker), run status running, target and profile listed in the run's
  config, target confirmed and unexpired, budget left. The tool sits in no
  MCP profile other than the flow worker's default.
- Audit log: `security.target.{create,update,delete,confirm}`,
  `security.profile.{create,update,delete,test}` (no secret in detail),
  `security.review.start` with hosts and accounts by name.

## g. Task plan

Waves: **1** = T1, T2, T3, T6, T7 in parallel; **2** = T4, T5 (T4 codes against
T3's API, T5 lands after T2 because both edit the flow engine); **3** = T8. Shared files are named; everything else is disjoint.

| Task | Files (owned) | Acceptance (each test fails without the change) |
| --- | --- | --- |
| **T1 Images in flows** | otto-flows `types.rs` (StartThreadFlowReq, ThreadFlowRun only), `service.rs`, `store.rs` (runs columns), `executor.rs`, `api.rs` (attachment route); otto-agent-run `step.rs`; otto-agent-protocol `step_runner.rs`; migration 1; UI `RuntimeStartComposer.svelte`, `FlowPresetBar.svelte`, `NewThreadStage.svelte`, `FlowStoryEntry.svelte`, `lib/api/thread-flows.ts`; contracts thread-flows section | Rust: a flow started with a PNG gives the planner's first `RuntimePromptReq` that image (fake runtime), a reused thread does not get it twice, a bad MIME is 415; UI unit: launching a flow with an image no longer shows "A flow takes text only" and sends `attachments` |
| **T2 Run-context files + digest** (fixes ii, iii) | otto-flows `context.rs` (new: write/refresh `.otto-flow-context/`), `token_opt.rs` (digest → `repos.md`, excludes), `engine/tasks.rs`, `engine/verify.rs`, `engine/review.rs`, `engine.rs` (the prompt sites in the fix-iii table), `engine/agents.rs` (digest line, context write before each call), `engine/tests.rs` (digest tests), `docs/design/thread-flows-goal-loop.md` | a **150-check** run: the coverage agent's prompt names `checklist.md`, is under 8 KiB, and the file in its working directory holds all 150 checks, the last one included (fake executor reads the cwd); same for 150 tasks and for the final summary's inputs; `repos.md` lists every root of a three-repository folder; `.otto-flow-context` never appears in a task's changed files, a diff stat or `git status` of the live checkout; it is removed when the run ends; the digest line in the prompt is ≤ 1 KiB on a 10,000-file fixture |
| **T3 Targets, profiles, send** | otto-security `src/review/{mod,targets,profiles,send,redact,log}.rs`, `lib.rs` (one line), `Cargo.toml`; otto-apiclient `engine/send.rs` (a pinned send: confirmed addresses only); migration 2; test fixture server `otto-security/src/review/fixture.rs` (cfg test + feature for reuse): login endpoint, accounts A and B, `GET /api/orders/{id}` with an IDOR, a second origin with a static header token and HEAD 405 | out-of-scope path / `//host` / unsafe method / excluded path refused; a DNS answer outside the confirmed set refused; login → inject as bearer, header and cookie; 401 → one re-login; failed login not retried; the limiter holds 3 req/s under 10 concurrent callers; the password and token never appear in the request log, a redacted body or any `tracing` output captured by the test |
| **T4 Deterministic checks + cases** | otto-security `src/review/{matrix,checks,job,cases,probes,verdicts}.rs`, `dast.rs` (secret-file auth), `zap.rs` (auth env), `passive.rs` (export `inspect_headers` for reuse) | against the T3 fixture with **no agent at all**: D5 confirms the unauthenticated route, D6 confirms the IDOR (daemon verdict), D7 does not report the expected HEAD 405, D8 confirms `alg: none` acceptance on a fixture route built to accept it; a `swap_identity` case on the IDOR route returns `unexpected` with two request ids; a `probe` case uses only catalog payloads (an agent-supplied payload field is rejected); cases outside scope are `refused` with the reason; Nuclei argv contains no credential (assert on the built command) |
| **T5 Routes, RBAC, MCP, flow integration** | otto-ide `http/security_targets.rs`, `http.rs` (mount); otto-server `policy.rs`, `modules/ctx_impls.rs` (SecurityHost); otto-mcp `outward/flows.rs`, `outward/refs.rs`; ottod `mcp_tools.rs` + snapshot; otto-flows `security.rs` (new: SecurityRunConfig, SecurityHost trait), `presets.rs`, `engine.rs` (scan job, pentest lanes, declined lanes, deterministic summary fallback), `engine/agents.rs` (authorization context block), `playbooks.rs`, `types.rs` (FlowPresetConfig.security, ThreadFlowFinding.verdict/meta only), `store.rs` (findings columns); migration 3; contracts | agent token gets 403 on every new person-only route and on starting a flow with targets; `otto.security_run_cases` from a thread of another run is 403; a lane reply with `declined` is recorded as "declined by <provider>" and the run continues (fake runner); the two catalogs list the tool with the same schema (parity test) and tools/list stays under its byte budget; preset test: `security-audit` head is `[security_scan, pentest, verify_findings]` when `security` is set; report export returns valid SARIF 2.1.0 for a run with confirmed findings |
| **T6 UI** | `ui/src/modules/threads/flows/SecurityReviewSetup.svelte` (new), `securityReview.ts` (new), `FlowQuickConfig.svelte`, `FlowFindingsView.svelte` (verdict filter, case/request evidence, lane states with "Run this lane with…"), `FlowSummaryView.svelte` (export in ⋯), `ui/src/lib/api/security-review.ts` (new), `types.ts` (new section), `ui/src/modules/ide/security/IdeSecurityPage.svelte` (reviews line) | unit: the wizard cannot start with an unconfirmed target or a failed profile; the secret field is never pre-filled from GET; `npm run check` passes (tokens only, Modal, no native dialogs); light/dark screenshots |
| **T7 Checklist** | `crates/otto-skills/assets/skills/review/security-review/{SKILL.md, references/pentest-checklist.md, references/closure-and-severity.md, NOTICE}` | skills lint/eval suite passes; the checklist names every lane item above with the case kinds and probe families that test it (no request scripts); SKILL.md points to it only for runs with targets |
| **T8 End to end** | `ui/e2e/security-review-flow.spec.ts`, `ui/e2e/fixtures/security-targets.mjs` (Node twin of the T3 fixture, two origins on two ports), `crates/otto-server/tests/security_review.rs` + its `it.rs` line | Rust (fake agent runner): one run over **two** fixture targets; deterministic findings for both; the IDOR is confirmed with request ids; with every fake agent replying `declined`, the run still completes with the daemon's confirmed findings and a Coverage section naming each declined lane; after the run the password and token strings occur nowhere in the SQLite file, the data dir, the event log or the transcripts; e2e (isolated daemon): wizard → confirm → start → Review tab shows a confirmed IDOR and SARIF downloads |

Shared files, in landing order: otto-flows `types.rs` and `store.rs` (T1 then
T5, different structs/functions); `engine.rs` and `engine/agents.rs` (T2 then T5);
`ui/src/lib/api/types.ts` (T1 then T6, separate sections); `engine/tests.rs` (T2
only; T1 and T5 put tests in new files under `engine/tests/` and the integrator
adds their `mod` lines).

## Open questions (owner only)

1. **Production hosts**: allow `environment: production` at all? Proposal: allowed,
   safe methods forced, 1 req/s, Nuclei/ZAP off, and a typed host-name
   confirmation.
2. **Test accounts**: may the review use the two staging accounts for
   cross-account checks, and are they disposable (a state-changing test could
   change their data)? Who are account A and B on each gateway?
3. **VPN staging**: do `*.stgmultbrand.com` resolve to private addresses over
   OpenVPN? If yes, `allow_private` is needed and the confirmation binds those
   addresses.
4. **Login details**: for `gateway`, which `version` and `brand_id` to log in with,
   and where the token comes back (body field or header)? "Test login" can
   discover it, but only after he enters the account.
5. **Rate**: is 3 req/s per target acceptable on staging (WAF / Cloudflare
   rules might block the Mac's IP)? Should requests carry an identifying
   header (e.g. `X-Otto-Security-Review: <run id>`) so his logs and WAF can tell
   them apart?
6. **Fix step**: default "report only" — or should confirmed findings go
   straight into the fix loop?
7. **Declined lanes**: keep "Run this lane with…" a manual choice (proposed),
   or fall back automatically to the next enabled provider?
