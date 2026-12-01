#!/usr/bin/env bash
# Defensive Security Audit — deterministic, read-only candidate surface scanner.
#
# Scans a repository or service directory for high-signal security review HINTS:
#   - Injection & parsing sinks (SQL/ClickHouse/NoSQL, shell, SSRF, path, templates, XML, deser)
#   - AuthN/AuthZ & multi-tenant scoping patterns (routes, DAOs, Redis keys, Kafka consumers)
#   - Financial / concurrency smells (float money, balance reads/updates, idempotency)
#   - Crypto, JWT, secrets & log-leakage smells
#   - Cloudflare / reverse-proxy header trust, CORS, Cache-Control, and TLS/IaC settings
#
# IMPORTANT: Every hit is a HINT to inspect by hand — NEVER a confirmed finding.
#   - A parameterized query and a string-built query can match the same regex.
#   - Absence of hits proves nothing (custom wrappers, indirect helpers, external config).
#   - This script is strictly read-only and never modifies files or sends network traffic.
#
# Usage: audit-surface-scan.sh [target-dir]
set -uo pipefail

target="${1:-.}"
if [ ! -d "$target" ]; then
  echo "error: target directory '$target' does not exist" >&2
  exit 1
fi

echo "== Defensive Security Audit — Read-Only Surface Hints =="
echo "== Target: $target =="
echo "== NOTE: Hits below are HINTS to verify in code, NOT confirmed findings =="

use_rg=0
if command -v rg >/dev/null 2>&1; then
  use_rg=1
fi

scan() {
  local label="$1"
  local pat="$2"
  local hits=""
  if [ "$use_rg" -eq 1 ]; then
    hits=$(rg -n --no-heading --color=never \
      --glob '!.git/**' \
      --glob '!node_modules/**' \
      --glob '!vendor/**' \
      --glob '!target/**' \
      --glob '!dist/**' \
      --glob '!build/**' \
      --glob '!*.min.js' \
      --glob '!*.lock' \
      --glob '!package-lock.json' \
      -e "$pat" "$target" 2>/dev/null | head -50)
  else
    hits=$(grep -rnE \
      --exclude-dir=.git \
      --exclude-dir=node_modules \
      --exclude-dir=vendor \
      --exclude-dir=target \
      --exclude-dir=dist \
      --exclude-dir=build \
      --exclude='*.min.js' \
      --exclude='*.lock' \
      --exclude='package-lock.json' \
      "$pat" "$target" 2>/dev/null | head -50)
  fi
  if [ -n "$hits" ]; then
    echo
    echo "-- $label --"
    printf '%s\n' "$hits"
  fi
}

# 1. Injection & parsing sinks
scan "SQL / ClickHouse / NoSQL query construction (verify parameterized & allow-listed identifiers)" \
  'fmt\.Sprintf\([^)]*(SELECT|INSERT|UPDATE|DELETE|WHERE|ORDER BY|PREWHERE)|squirrel\.Expr\(|rawQuery|Raw\(|clickhouse|bson\.M|\$where|\$regex|\bEVALSHA\b|\blua\b'

scan "Command / template / XSS / XML / deserialization sinks (verify argv arrays, safe parsers, encoding)" \
  'os/exec|Command\(|sh -c|shell=True|innerHTML|dangerouslySetInnerHTML|\{@html|v-html|template\.HTML|yaml\.load\b|pickle\.loads?|ObjectInputStream|DocumentBuilderFactory'

scan "SSRF & path/archive sinks (verify DialContext IP blocklist, redirects, canonical path containment)" \
  'http\.Get\(|http\.NewRequest|resty|axios\.|fetch\(|HttpClient|filepath\.Join|os\.Open|ZipEntry|tar\.NewReader|extractall'

# 2. AuthN, AuthZ & multi-tenant isolation
scan "Route registration & auth middleware (verify every route sits behind auth + role check)" \
  '\.(Get|Post|Put|Patch|Delete|Group|Handle|Route)\(|@RequestMapping|@GetMapping|@PostMapping|router\.(get|post|put|delete)|requireAuth|middleware'

scan "Multi-tenant / cache / consumer touchpoints (verify brand_id / tenant_id / user_id scope)" \
  'brand_id|brandId|tenant_id|tenantId|GetBrandConnector|redis\.|SetEX|HGet|Kafka|sarama|confluent|sqs|Consumer'

# 3. Financial & concurrency invariants
scan "Financial / balance / wallet / idempotency patterns (verify atomic update, locks, decimal math)" \
  'balance|wallet|deposit|withdraw|payout|refund|idempotency|FOR UPDATE|float64.*(amount|price|balance|fee|rate)|float32.*(amount|price|balance|fee|rate)'

# 4. Crypto, JWT, secrets & log exposure
scan "JWT / crypto / RNG / TLS verification smells (verify alg pinning, CSPRNG, TLS verify)" \
  'ParseUnverified|alg.*none|HS256|math/rand|Math\.random|InsecureSkipVerify|rejectUnauthorized.*false|verify\s*=\s*[Ff]alse|md5|sha1\b|ConstantTimeCompare'

scan "Secrets & sensitive-data logging smells (verify no hardcoded creds or secret/PII logging)" \
  '(api[_-]?key|jwt[_-]?secret|client[_-]?secret|private[_-]?key|passwd|password)\s*[:=]\s*["'\''][^"'\'' ]{6,}|BEGIN (RSA|EC|OPENSSH|PRIVATE)|AKIA[0-9A-Z]{16}|logger\.[A-Za-z]+\([^)]*(password|token|secret|authorization|cookie|card|body)'

# 5. Cloudflare / reverse-proxy headers, caching, CORS & IaC posture
scan "Cloudflare / proxy headers & trusted-proxy settings (verify origin auth & CIDR allow-list)" \
  'CF-Connecting-IP|True-Client-IP|CF-Ray|CF-Visitor|X-Forwarded-For|X-Real-IP|X-Forwarded-Host|EnableTrustedProxyCheck|TrustedProxies|set_real_ip_from|cloudflare_'

scan "Cache-Control, CORS & cookie security headers (verify private,no-store / Vary / HttpOnly / Secure)" \
  'Cache-Control|Access-Control-Allow-Origin|Access-Control-Allow-Credentials|AllowOrigins|AllowCredentials|SameSite|HttpOnly|Strict-Transport-Security|ssl_mode|flexible'

echo
echo "== Scan complete. Trace each candidate through callers, middleware, DAOs, and IaC before reporting. =="
