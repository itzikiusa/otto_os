# Severity Calibration, CWE/OWASP Mapping & Evidence Bar

Security findings earn engineering action when severity tracks **real exploitability and
business impact** — not generic checklist anxiety.

---

## 1. Severity Ladder

| Severity | Criteria | Concrete Examples |
|---|---|---|
| **Critical** | Directly exploitable with high impact and low/no preconditions: unauthenticated RCE, SQL/NoSQL/ClickHouse injection on public path, cross-tenant data access or arbitrary account takeover, unguarded financial double-spend / balance manipulation, live production secret leaked in repo/logs, auth completely missing on sensitive mutation. | Unparameterized SQLi in public endpoint; missing `brand_id` scope allowing cross-brand wallet withdrawal; concurrent double-spend on balance debit; hardcoded live signing key or DB password; JWT `alg: none` / unverified signature accepted. |
| **High** | Real, reachable vulnerability with an authenticated precondition or serious blast radius: IDOR/BOLA between users within a tenant, BFLA allowing regular user to invoke admin action, SSRF reaching internal/metadata IPs, stored XSS, path traversal reading arbitrary files, direct-to-origin exposure breaking IP allow-lists/WAF on public API, reachable high-severity CVE in active call path. | Authenticated user reads another user's payout via `?id=`; SSRF without private-IP/DNS-rebinding check; unauthenticated origin IP accepting forged `CF-Connecting-IP`; `Cache-Control` missing on authenticated PII cached by CDN; missing idempotency on payment callback causing duplicate credit. |
| **Medium** | Meaningful security weakness requiring chained preconditions, non-default config, or narrower impact: sensitive PII/tokens written to internal logs, weak RNG on non-primary token, missing CSRF on cookie-auth non-critical write, permissive CORS without credentials, ReDoS on bounded endpoint, missing rate limiting on auth/OTP endpoint, SSL/TLS `Full` (non-strict) mode. | Request body containing bearer token logged at INFO; `Access-Control-Allow-Origin` weak suffix check; `SameSite` omitted on session cookie; verbose SQL/stack trace returned in 500 response; WAF exemption overly broad on `/api/*`. |
| **Low** | Defense-in-depth hardening gap with no standalone exploit path: missing secondary security header (HSTS/CSP/X-Content-Type-Options), unused risky helper function, unreachable dependency CVE in `go.mod`/`package-lock.json`, minor config tightening. | Missing `X-Content-Type-Options: nosniff` on JSON API; unreachable CVE in indirect dependency (verified via call-graph); missing `Vary: Origin` on uncached route; `TODO` comment on security guard. |

### Defense-in-Depth Rule for Cloudflare / Edge Mitigations
- If Cloudflare WAF or a proxy rule likely blocks a naive trigger for an origin vulnerability,
  **document the edge mitigation explicitly**, note how it affects immediate operational
  urgency, and **still report the origin fix** at its underlying severity (or at most note
  the mitigated urgency alongside the origin severity).
- Rationale: WAF rules are bypassed by parser differentials, direct-to-origin exposure,
  internal lateral movement, or future rule changes. Origin code must remain safe standalone.

---

## 2. CWE & OWASP Top 10 Quick Reference

Map every finding to the most specific CWE and OWASP Top 10 (2021) category:

| Vulnerability Class | Primary CWE(s) | OWASP Top 10 (2021) |
|---|---|---|
| Missing authn / broken auth | CWE-306, CWE-287 | A07:2021 Identification & Authentication Failures |
| IDOR / BOLA / Missing tenant scope | CWE-639, CWE-284 | A01:2021 Broken Access Control |
| BFLA / Missing role check | CWE-285, CWE-862 | A01:2021 Broken Access Control |
| Mass assignment | CWE-915 | A01:2021 Broken Access Control / A04:2021 |
| SQL / ClickHouse / NoSQL injection | CWE-89, CWE-943 | A03:2021 Injection |
| Command / Template / XSS injection | CWE-78, CWE-1336, CWE-79 | A03:2021 Injection |
| Path traversal / Zip Slip | CWE-22 | A01:2021 Broken Access Control |
| SSRF | CWE-918 | A10:2021 Server-Side Request Forgery |
| Financial race / TOCTOU / Idempotency | CWE-362, CWE-367, CWE-841 | A04:2021 Insecure Design |
| Float money / Integer overflow | CWE-681, CWE-190 | A04:2021 Insecure Design |
| Weak crypto / RNG / TLS verify off | CWE-327, CWE-330, CWE-295 | A02:2021 Cryptographic Failures |
| JWT verification flaw | CWE-347 | A07:2021 Identification & Authentication Failures |
| Hardcoded secret / Secret in logs | CWE-798, CWE-532 | A02:2021 / A09:2021 |
| Verbose error / Stack trace leak | CWE-209 | A05:2021 Security Misconfiguration |
| CORS / Cookie / Cache / CF misconfig | CWE-942, CWE-614, CWE-525 | A05:2021 Security Misconfiguration |
| Unsafe deserialization / XXE | CWE-502, CWE-611 | A08:2021 / A05:2021 |
| ReDoS | CWE-1333 | A05:2021 / A04:2021 |
| Reachable vulnerable dependency | CWE-1395 | A06:2021 Vulnerable & Outdated Components |

---

## 3. Evidence Bar & False-Positive Filter

Before including any finding in the report, verify all five gates:

1. **Exact Verified Location:** every cited `file:line` was read directly from the workspace.
   Never guess line numbers or invent file paths.
2. **End-to-End Trust-Boundary Trace:** show where untrusted input enters, how it crosses
   layers (router → middleware → service → DAO/cache/client), and the exact missing control
   or flawed invariant.
3. **Confidence Label:**
   - **Confirmed:** full path verified in code/config.
   - **Likely:** strong code evidence, one upstream/infra precondition could not be read
     locally (state exactly what to check).
   - **Unverified (Infra/Runtime):** config lives outside the repo (e.g. Cloudflare dashboard,
     AWS Security Group, Prod env var) — list under *Unverified Edge/Runtime Checks*, not as
     a confirmed Critical bug.
4. **Sanitizer Verification:** double-check whether an upstream middleware, ORM binder,
   DB constraint, or custom validator already neutralizes the issue before raising it.
5. **Defensive Remediation + Test:** pair every finding with a concrete minimal code/config
   diff and a specific unit/component regression test that fails before the patch and passes
   after. Never include weaponized exploit code or attack scripts.
