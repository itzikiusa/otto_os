# Security Audit (`security-audit`)

A bundled, strictly defensive security audit skill for Otto Threads (Claude Code / Codex
sessions — no external API key required).

## What It Covers

- **Multi-angle code & architecture audit:** injection & parsing sinks (SQL, NoSQL,
  ClickHouse, command, SSRF, path traversal, template, XSS, deserialization, XXE, ReDoS),
  AuthN/AuthZ & multi-tenant isolation (`brand_id` / `tenant_id` / `user_id` across DAOs,
  caches, and message consumers), financial/concurrency safety (idempotency, races, TOCTOU,
  money precision), and crypto/sessions/secrets.
- **Scanner & dependency triage:** verifying Trivy, Opengrep, govulncheck, gosec, and
  gitleaks alerts against real call sites and runtime versions.
- **Cloudflare & edge posture review:** origin exposure, mTLS/Authenticated Origin Pulls,
  proxy-header trust (`CF-Connecting-IP`, `X-Forwarded-For`, `X-Real-IP`), cache/CORS
  hygiene, SSL/TLS & WAF/rate-limit posture, plus read-only Cloudflare Security Events and
  Coralogix defensive log anomaly triage.

## Installation & Usage

Install from **Skills Lab → Bundled → Review → `security-audit`** in Otto, then invoke it
in an Otto Thread against any workspace repository, service directory, or scanner report.

Optional deterministic hint scan before manual tracing:

```bash
./scripts/audit-surface-scan.sh /path/to/repo-or-service
```

The audit stays read-only by default and outputs a structured defensive report with
remediation patches and regression test recommendations.
