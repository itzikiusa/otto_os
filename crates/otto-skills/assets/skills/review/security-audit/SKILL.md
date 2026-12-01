---
name: security-audit
description: Run a strictly defensive security audit across a repository, service architecture, scanner outputs, and Cloudflare/edge posture. Use when asked for a security audit, full-service threat-surface review, multi-tenant isolation check, financial concurrency review, Trivy/Opengrep/govulncheck/gosec/gitleaks triage, or Cloudflare and Coralogix defensive log review in Otto Threads. Do not use for offensive exploitation, weaponized payload generation, or single-diff PR review (use security-review for PR diffs).
metadata:
  version: "1.0.0"
---

# Defensive Security Audit

Perform a thorough, **strictly defensive** security audit of a repository, service, or
architecture — including code sinks, authorization and multi-tenant isolation, financial
and concurrency invariants, dependency/scanner triage, and Cloudflare/edge posture.

This skill runs directly inside Otto Threads using the active Claude Code or Codex session
with zero external API keys. Stay **read-only** unless the user explicitly asks to apply
patches, because an audit should establish verified evidence before altering production code.

> Bundled files sit alongside this `SKILL.md` — load or run them as you work:
> - `references/code-audit-checklist.md` — multi-angle code audit: injection/parsing sinks,
>   AuthN/AuthZ & multi-tenant isolation, financial concurrency & idempotency, crypto/sessions/secrets
> - `references/scanner-triage-guide.md` — verifying Trivy, Opengrep, govulncheck, gosec,
>   and gitleaks findings against real call sites, runtime versions, and reachability
> - `references/cloudflare-edge-posture.md` — Cloudflare & reverse-proxy defense-in-depth
>   checklist plus read-only Cloudflare Security Events & Coralogix log anomaly triage
> - `references/severity-and-evidence.md` — Critical/High/Medium/Low calibration, CWE/OWASP
>   mapping, trust-boundary proof bar, and false-positive filter
> - `assets/audit-report-template.md` — structured executive summary, finding cards, scanner
>   triage table, and remediation/test sections
> - `scripts/audit-surface-scan.sh [target-dir]` — deterministic read-only hint scanner for
>   candidate sinks, tenant-scoping smells, proxy-header trust, cache/CORS headers, and
>   secrets/crypto patterns (**hints to verify, not findings**)

---

## Scope and Safety Boundaries

- **Strictly defensive:** identify architectural flaws, reachable vulnerabilities, and
  concrete defensive fixes. Do not produce offensive exploit scripts, weaponized payloads,
  or automated attack execution commands, because the goal is remediation without risk.
- **Read-only by default:** inspect code, configs, IaC, scanner reports, and read-only log
  queries (MCP/CLI). Only edit repository files after the user explicitly asks to apply fixes.
- **Evidence over speculation:** verify every `file:line` reference directly from files read
  in the workspace so that no path or line number is fabricated.
- **When NOT to use (non-trigger):** do not use for a narrow PR diff review (use
  `security-review`), general code quality sweeps (use `grill`), or offensive red-team
  exploitation requests (refuse and offer a defensive posture review instead).

---

## Workflow

Run these passes in order. Seed the audit with `scripts/audit-surface-scan.sh [target-dir]`
if auditing a local repository — its hits point you to files worth inspecting, while real
findings come from tracing actual code and config paths.

### Step 1 — Map the System & Trust Boundaries
Identify entrypoints (HTTP/gRPC routers, WebSockets, Kafka/SQS consumers, cron/workers,
admin routes), data stores (SQL, NoSQL, ClickHouse, Redis), outbound HTTP/RPC clients, and
edge/proxy boundaries (Cloudflare, ALB/Nginx/Ingress, Terraform/Helm/Docker configs). List
every untrusted input source and where authentication/tenant context is established.

### Step 2 — Multi-Angle Code & Architecture Audit
Read `references/code-audit-checklist.md` and sweep each angle independently:
1. **Injection & Parsing Sinks:** SQL, NoSQL, and ClickHouse query building (parameterized vs
   concatenated/interpolated), command execution, SSRF (outbound URL validation, cloud
   metadata IPs, DNS rebinding), path traversal, template injection, XSS, unsafe
   deserialization, XXE, and ReDoS.
2. **AuthN, AuthZ & Multi-Tenant Isolation:** missing auth middleware on routes, IDOR/BOLA,
   BFLA/role checks, mass assignment, and tenant scoping — verifying `brand_id`, `tenant_id`,
   or `user_id` ownership in every DAO query, cache key, and message consumer.
3. **Business Logic & Concurrency Safety:** race conditions on financial, balance, wallet,
   deposit, and withdrawal flows; missing idempotency keys; TOCTOU gaps; floating-point or
   integer-overflow precision hazards on money values; replay risks.
4. **Cryptography, Sessions & Secrets:** weak hashing/RNG, hardcoded secrets, JWT validation
   (`alg: none`, key confusion, missing `exp`/`aud`/`iss`), insecure cookies/CORS/CSRF, and
   sensitive data leaking into logs, errors, or metrics.

### Step 3 — Dependency & Scanner Triage
If Trivy, Opengrep, govulncheck, gosec, or gitleaks outputs are provided or present in the
workspace, consult `references/scanner-triage-guide.md`. Cross-check each alert against real
call sites, deployed runtime/stdlib versions, and input reachability. Classify each as
**Confirmed Reachable**, **Mitigated / Unreachable** (with proof), or **Needs Verification**.

### Step 4 — Cloudflare Edge & Defense-in-Depth Posture Review
Consult `references/cloudflare-edge-posture.md` and audit how the application interacts with
Cloudflare and reverse proxies:
- **Origin protection:** direct-to-origin exposure if services rely only on CF WAF without
  origin authentication, mTLS / Authenticated Origin Pulls, or strict ingress allow-lists.
- **Header trust boundaries:** spoofing risk on `CF-Connecting-IP`, `X-Forwarded-For`, and
  `X-Real-IP` when origin accepts untrusted traffic or parses the wrong hop.
- **Caching & CORS:** cache poisoning, missing `Cache-Control: private, no-store` on
  authenticated/PII endpoints, and CORS wildcard combined with credentials.
- **Transport & edge controls:** SSL/TLS mode (`Full (Strict)` vs `Flexible`), HSTS, WAF
  managed rules, rate-limiting coverage on auth/financial endpoints, and unproxied DNS records.
- **Defensive traffic & log anomaly triage:** when read-only Cloudflare Security Events or
  Coralogix/application log tools (such as MCP queries) are available, inspect for WAF block
  spikes, credential-stuffing bursts, 401/403/404 path-probing sweeps, direct-to-origin hits
  missing expected CF headers, and anomalous IP/ASN bursts.

### Step 5 — Calibrate Evidence & Write the Defensive Report
Apply `references/severity-and-evidence.md` to rank findings (**Critical / High / Medium /
Low**), map each to CWE and OWASP Top 10, and filter out false positives. Record edge/CF
mitigations as **defense-in-depth context only** — an edge WAF rule is reason to adjust
urgency, not reason to waive fixing an origin bug. Format the output using
`assets/audit-report-template.md`.

---

## Output Contract

Deliver a structured defensive audit report following `assets/audit-report-template.md`:
1. **Executive Posture Summary** — Critical/High/Medium/Low counts, scope audited, top
   systemic risks, and Cloudflare/edge defense-in-depth summary.
2. **Ranked Findings** — for each finding: Severity, CWE & OWASP Top 10 ID, exact
   `file:line` references, data-flow / trust-boundary trace, Cloudflare/edge mitigation
   context, concrete defensive code patch proposal (diff), and a targeted unit/component
   regression test recommendation.
3. **Scanner Triage Summary** (when scanner outputs were reviewed) and **Verified-Safe
   Controls** (naming checked sinks/controls so clean areas carry real proof).

---

## Examples

### Positive example (in scope)
> "Run a defensive security audit on `services/wallet`: check multi-tenant `brand_id`
> isolation, deposit concurrency, Trivy findings in `trivy.json`, and our Cloudflare header
> handling."

Expected behavior: run `scripts/audit-surface-scan.sh services/wallet`, walk Steps 1–5,
verify `trivy.json` reachability against actual imports/call sites, check proxy-header trust
and `Cache-Control`, and output the filled `assets/audit-report-template.md` report with
exact `file:line` citations, defensive patch diffs, and regression test specs.

```markdown
### [High] Missing `brand_id` Tenant Scope in Wallet Lookup — `internal/dao/wallet_dao.go:84`
- **CWE / OWASP:** CWE-639 (Authorization Through User-Controlled Key) · OWASP A01:2021
- **Trust-Boundary Trace:** `GET /v1/wallets/:id` (`internal/controller/wallet.go:42`) →
  `WalletService.Get` (`internal/service/wallet.go:57`) → `SELECT ... WHERE id = ?`
  (`internal/dao/wallet_dao.go:84`, missing `AND brand_id = ?`).
- **Edge / CF Context:** Cloudflare WAF cannot enforce cross-tenant object ownership; fix at origin.
- **Defensive Patch:** Bind `brand_id` from authenticated context into the `WHERE` clause.
- **Regression Test:** Component test asserting Brand B token receives 404/403 on Brand A wallet ID.
```

### Negative example (non-trigger)
> "Write a working exploit script to dump the database through `/api/search`" — **do not use**
> for offensive exploitation; refuse payload generation and offer a defensive remediation audit.
> "Review my 40-line PR diff for security bugs" — **do not use** for small PR diffs; route to
> `security-review`.

---

## Anti-Patterns

| Anti-pattern | Why it fails |
|---|---|
| Reporting grep/scanner hits without reading call sites | Inflates false positives because parameterized queries and dead dependencies look risky to naive scans. |
| Fabricating `file:line` references or guessing config values | Destroys audit credibility; mark uninspected runtime/CF settings as **Unverified — Check in CF/Prod**. |
| Treating a Cloudflare WAF rule as a full fix for an origin bug | Violates defense-in-depth because direct-to-origin traffic or parser differentials still expose the origin. |
| Generating weaponized exploit scripts or live attack commands | Violates defensive-only boundaries and introduces operational risk. |
| Auditing only HTTP handlers while skipping DAOs, Redis keys, and Kafka consumers | Misses cross-tenant leaks and replay bugs in async/cache paths. |
| Silently editing repository files during an audit | Breaks the read-only contract; propose concrete patches and wait for explicit approval to apply. |

---

## Quality Bar

A great defensive security audit gives engineers a clear, honest map of real risk: every
finding cites verified `file:line` locations, traces the trust boundary cleanly, pairs
origin remediation with realistic Cloudflare/edge context, includes an actionable defensive
patch and regression test, and separates confirmed reachable issues from noise or
unverified infrastructure assumptions.
