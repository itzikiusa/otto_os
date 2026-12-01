# Cloudflare Edge, Reverse-Proxy Posture & Defensive Log Triage

Edge protections (Cloudflare WAF, Bot Management, DDoS, Rate Limiting) are a vital
defense-in-depth layer — **never a substitute for fixing origin vulnerabilities**. Audit
both how the origin interacts with Cloudflare and what defensive signals appear in logs.

When Cloudflare zone settings or Terraform/IaC configs are not present in the repo, mark
runtime-only items as **Unverified — Check in Cloudflare Dashboard / IaC** rather than
guessing their state.

---

## 1. Origin Exposure & Direct-to-Origin Protection

Services sitting behind Cloudflare frequently break security assumptions if the origin IP
or load balancer remains publicly reachable directly.

- **Origin authentication / allow-listing:** check Terraform, AWS Security Groups, Kubernetes
  Ingress/NetworkPolicy, Nginx/Envoy configs, and app middleware for:
  - **Cloudflare Tunnel (`cloudflared`)** or **Authenticated Origin Pulls (mTLS)** verifying
    Cloudflare's client certificate at the edge/ALB/Ingress, OR
  - Strict origin firewall / Security Group rules allowing inbound `80/443` **only** from
    published Cloudflare IP ranges + a secret origin verification header/mTLS (IP allow-list
    alone still permits another Cloudflare account to point a proxied domain at the origin IP
    unless Host + mTLS/origin-secret is checked).
- **Host header validation:** ensure the origin validates the `Host` header against an
  explicit allow-list of owned domains.
- **Unproxied DNS records & origin IP leaks:** inspect DNS Terraform/IaC for gray-cloud
  (`proxied = false`) `A`/`AAAA`/`CNAME` records pointing to the same origin IP/LB (e.g.
  `origin.*`, `staging.*`, `api-direct.*`, `mail.*`), or MX/SPF/old TLS cert SANs exposing
  the origin IP.

---

## 2. Proxy & Client-IP Header Trust Boundaries

- **Spoofable headers (`CF-Connecting-IP`, `True-Client-IP`, `X-Forwarded-For`, `X-Real-IP`):**
  - If the origin accepts direct non-Cloudflare traffic, an external caller can forge
    `CF-Connecting-IP` or `X-Forwarded-For` to evade IP rate limits, geo/brand restrictions,
    audit-log attribution, or admin IP allow-lists.
  - Verify `trusted_proxies` / Fiber `EnableTrustedProxyCheck` / Gin `SetTrustedProxies` /
    Nginx `set_real_ip_from` is explicitly scoped to known proxy CIDRs — never trust `*` or
    `0.0.0.0/0`.
  - When parsing `X-Forwarded-For`, verify the app takes the right-most untrusted hop (based
    on known proxy depth), not the attacker-controlled left-most value.
- **Scheme & Host headers (`X-Forwarded-Proto`, `X-Forwarded-Host`, `CF-Visitor`):**
  - Verify password-reset links, OAuth callback URLs, webhook links, and redirects do **not**
    construct absolute URLs from untrusted `Host` / `X-Forwarded-Host` headers (host-header
    poisoning / open redirect). Use configured canonical base URLs.

---

## 3. Caching, Cache Poisoning & CORS at the Edge

- **Authenticated / PII response caching (CWE-525):**
  - Confirm authenticated endpoints, user profiles, wallet/balance responses, session/token
    endpoints, and error pages emit `Cache-Control: private, no-store` (or `no-store`).
  - Watch for Cloudflare Cache Rules ("Cache Everything") or CDN rules that cache dynamic
    routes containing `Set-Cookie`, `Authorization`, or tenant-specific data, or ignore query
    strings / `Vary` headers (web cache deception on paths like `/account/profile.css`).
- **Cache poisoning vectors:** check whether unkeyed headers (`X-Forwarded-Host`,
  `X-Original-URL`, `X-Rewrite-URL`, `X-Forwarded-Scheme`) influence response bodies, links,
  or redirects on cacheable endpoints.
- **CORS interaction with caching:** if an endpoint reflects a validated `Origin` header,
  verify `Vary: Origin` is always sent so Cloudflare does not serve Tenant A's CORS headers
  to Tenant B. Flag `Access-Control-Allow-Origin: *` combined with `Allow-Credentials: true`.

---

## 4. SSL/TLS, HSTS, WAF & Rate-Limiting Posture

Inspect IaC (Terraform `cloudflare_*`, Ingress annotations, Helm charts) and app response
headers for:
- **SSL/TLS encryption mode:** require **`Full (Strict)`** (valid origin cert verified by
  Cloudflare). Flag `Flexible` (plaintext Cloudflare→origin, infinite redirect loops,
  spoofable scheme) or `Full` (unverified self-signed cert vulnerable to origin MitM).
- **Minimum TLS & HSTS:** TLS 1.2+ minimum, Always Use HTTPS enabled, HSTS header with
  appropriate `max-age` (`includeSubDomains` where safe).
- **WAF Managed Rules:** confirm Cloudflare Managed Ruleset + OWASP Core Ruleset are active
  on internet-facing zones; inspect custom WAF skip/allow rules for overly broad exemptions
  (e.g. skipping WAF for an entire `/api/*` prefix instead of a single audited field/route).
- **Rate-limiting coverage:** verify sensitive endpoints — login, OTP/2FA, password reset,
  registration, wallet deposit/withdrawal, bonus claim, search/export — have per-IP and
  per-account/tenant rate limits enforced at **both** edge (CF Rate Limiting) and origin
  (keyed on authenticated user/brand ID, not IP alone).

---

## 5. Defensive Traffic & Log Anomaly Triage (Read-Only)

When read-only observability tools are available (e.g. Coralogix MCP `query_dataprime` /
`query_promql_range`, Kubernetes read-only logs, or exported Cloudflare Firewall/Security
Events JSON/CSV), run a strictly read-only defensive sweep for these indicators:

### Defensive Indicator Checklist
1. **WAF Block & Challenge Spikes:** sudden increases in Cloudflare WAF `block` /
   `managed_challenge` events grouped by `ClientIP`, `ClientASN`, `ClientRequestPath`, and
   `RuleID` — distinguishes noisy scanners from targeted probing of a specific endpoint.
2. **Brute-Force & Credential Stuffing Bursts:** high volume of `401`/`403` or login-failure
   events on `/login`, `/auth`, `/token`, `/otp`, or `/reset` from one IP/ASN or distributed
   across many IPs targeting the same user/brand.
3. **401 / 403 / 404 Path-Probing Sweeps:** single IP/ASN hitting many distinct 404/403
   paths (`/.env`, `/admin`, `/actuator`, `/swagger`, `/graphql`, `/internal/*`) indicating
   automated reconnaissance.
4. **Direct-to-Origin Traffic Missing Expected CF Headers:** application/ingress access logs
   for public routes where `CF-Ray` or `CF-Connecting-IP` is **absent**, or where the remote
   peer IP is outside Cloudflare's published CIDR ranges — direct proof of origin exposure.
5. **Anomalous IP / ASN & Error Bursts:** spikes in `5xx` errors (possible parser crash,
   DoS, or injection probing), unusual `User-Agent` clusters, or high-frequency hits on
   financial/wallet/export endpoints from non-residential/hosting ASNs.

### Example Read-Only Coralogix DataPrime Queries (Adapt Field Names to Workspace Schema)
Check the schema first (`search_for_fields` or inspect sample logs), then query read-only:

```dataprime
// 1. Direct-to-origin indicator: public ingress hits missing CF-Ray header
source logs
| filter $d.http.path.startsWith('/api/') && ($d.http.headers.cf_ray == null || $d.http.headers.cf_ray == '')
| groupby $d.http.remote_addr, $d.http.host calculate count() as hits
| sortby hits desc
| limit 25
```

```dataprime
// 2. Auth brute-force / 401-403 bursts by client IP and path
source logs
| filter $d.http.status >= 401 && $d.http.status <= 403
| groupby $d.http.client_ip, $d.http.path, $d.http.status calculate count() as attempts
| filter attempts >= 20
| sortby attempts desc
| limit 30
```

```dataprime
// 3. 404 path-probing sweeps (many distinct paths per source IP)
source logs
| filter $d.http.status == 404
| groupby $d.http.client_ip calculate count() as total_404, count_distinct($d.http.path) as unique_paths
| filter unique_paths >= 15
| sortby unique_paths desc
| limit 25
```

Report anomaly findings defensively: summarize observed time window, affected routes/ASNs,
recommended Cloudflare WAF/rate-limit rules, and origin hardening actions. Never run active
probing or live traffic generation against external or production targets.
