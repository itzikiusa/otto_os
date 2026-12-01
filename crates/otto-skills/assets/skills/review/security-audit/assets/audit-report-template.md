# Defensive Security Audit Report

> Populate every section from verified workspace files, scanner outputs, and read-only
> observability queries. Remove optional sections (such as Scanner Triage or Traffic/Log
> Anomaly Summary) only when no input for them was in scope, and explicitly note what was
> not inspected.

---

## 1. Executive Posture Summary

- **Target / Scope Audited:** `<repo(s), service(s), branch/commit, IaC/config paths>`
- **Audit Mode:** Read-only defensive audit (no files modified)
- **Overall Risk Posture:** `Critical | Elevated | Moderate | Low`
- **Finding Counts:** Critical `N` · High `N` · Medium `N` · Low `N` · Unverified Infra Checks `N`

### Top Systemic Risks
1. `<Systemic pattern #1 — e.g. missing brand_id scoping across 3 wallet DAOs and Redis keys>`
2. `<Systemic pattern #2 — e.g. check-then-act balance updates without row lock or idempotency>`
3. `<Systemic pattern #3 — e.g. origin accepts forged CF-Connecting-IP without trusted proxy CIDR>`

### Cloudflare & Edge Defense-in-Depth Notes
- **Origin Protection:** `<Verified in IaC / Gap found / Unverified — check Cloudflare & SG>`
- **Proxy Header Trust:** `<Verified / Gap found — file:line>`
- **Caching & CORS:** `<Verified / Gap found — file:line>`
- **TLS / HSTS / WAF / Rate Limits:** `<Verified / Gap found / Unverified — check CF Zone>`
- **Defensive Log Triage:** `<Reviewed window & indicators / Not in scope>`

---

## 2. Ranked Findings

Order strictly by severity (`Critical` → `High` → `Medium` → `Low`), then by blast radius.
Emit one card per distinct root cause (group identical repeated instances in one card with
all affected `file:line` citations).

```markdown
### [SEVERITY] <Short, Specific Vulnerability Title> — `path/to/file.ext:line`

- **CWE / OWASP:** `CWE-XXX (<Name>)` · `OWASP AXX:2021 (<Category>)`
- **Confidence:** `Confirmed | Likely`
- **Affected Locations:**
  - Source / Entrypoint: `path/to/router_or_handler.ext:line`
  - Sink / Flawed Invariant: `path/to/service_or_dao.ext:line`
- **Data-Flow / Trust-Boundary Trace:**
  1. `<Where untrusted input enters or auth/tenant context is parsed>` (`file:line`)
  2. `<Intermediate call / missing guard / race window>` (`file:line`)
  3. `<Sink or invariant violation and exact impact>` (`file:line`)
- **Edge / Cloudflare Mitigation Context:**
  `<Whether Cloudflare WAF / Rate Limiting / Access mitigates naive exposure, and why the
  origin fix is still required for defense-in-depth>`
- **Defensive Code / Config Patch Proposal:**
```diff
- <vulnerable line(s)>
+ <defensive fix — parameterized query / tenant scope / atomic SQL update / strict header check>
```
- **Regression Test Recommendation:**
  `<Concrete unit or component test scenario: setup, inputs, and exact assertion that fails
  before the fix and passes after>`
```

---

## 3. Dependency & Scanner Triage Summary (When Scanner Output Was Provided)

| Scanner | Rule / CVE | Package / File | Classification | Verification Evidence | Action |
|---|---|---|---|---|---|
| `Trivy` | `CVE-YYYY-NNNNN` | `pkg@ver` (`go.mod:12`) | `Confirmed Reachable \| Mitigated / Unreachable \| Needs Verification \| False Positive` | `<Call site file:line or runtime version proof>` | `<Upgrade / Patch / Document>` |

---

## 4. Cloudflare & Defensive Log Anomaly Summary (When Logs / Edge Configs Were Inspected)

### Unverified Edge / Runtime Checks (Outside Repo)
- [ ] `<Item requiring check in Cloudflare Dashboard / AWS SG / Prod env — e.g. confirm SSL/TLS mode is Full (Strict) and Authenticated Origin Pulls are enforced on origin ALB>`

### Observed Defensive Log Indicators (Read-Only)
- **Window & Source:** `<UTC range, e.g. Coralogix / Cloudflare Security Events>`
- **Summary:** `<WAF block spikes, 401/403 brute-force bursts, 404 probing sweeps, direct-to-origin hits lacking CF-Ray, anomalous ASNs — with concrete defensive rules to tighten>`

---

## 5. Verified-Safe Controls

List high-risk surfaces that were inspected and verified safe so reviewers know they were
audited rather than skipped:
- `<file:line>` — `<Control verified, e.g. parameterized squirrel query + brand_id from auth ctx>`
- `<file:line>` — `<Control verified, e.g. atomic UPDATE ... WHERE balance >= ? with rows_affected check>`
- `<file:line>` — `<Control verified, e.g. Cache-Control: private, no-store on /v1/me>`
