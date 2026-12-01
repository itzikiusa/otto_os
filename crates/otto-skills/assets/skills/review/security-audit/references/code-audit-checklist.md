# Multi-Angle Code & Architecture Audit Checklist

Audit one angle at a time. Combining passes hides subtle bugs because each vulnerability
class lives in a different layer (router, service, DAO, cache, message consumer, config).

---

## 1. Injection & Parsing Sinks

Trace untrusted input (HTTP query/path/body/headers/cookies, WebSockets, uploaded files,
Kafka/SQS/webhook payloads, third-party API responses, and stored user-controlled DB values)
to every sink below.

### SQL, NoSQL & ClickHouse Injection (CWE-89, CWE-943)
- **SQL (MySQL, PostgreSQL, SQLite, MSSQL):** verify all values use bound parameters
  (`?`, `$1`, `@p1`, ORM/query-builder bindings). Flag `fmt.Sprintf`, string `+`, template
  literals, or `squirrel.Expr` interpolating user values.
- **Dynamic identifiers (`ORDER BY`, `GROUP BY`, table/column names):** bound parameters
  do not work for identifiers; require a strict static allow-list map (`"created_at": "created_at"`).
- **ClickHouse:** verify `clickhouse-go` / HTTP driver uses typed bound parameters
  (`@param` / `?`) rather than string-built `WHERE`, `IN (...)`, or `FORMAT` clauses.
  Watch dynamic `PREWHERE`, `LIMIT`, and `SETTINGS` interpolation.
- **NoSQL (MongoDB, Redis):** verify request JSON objects cannot smuggle query operators
  (`$ne`, `$gt`, `$where`, `$regex`, `$expr`) into `bson.M` / Mongoose filters. For Redis
  Lua (`EVAL`), pass keys in `KEYS[]` and values in `ARGV[]`, never interpolated into script text.

### Command Injection (CWE-78)
- Verify external processes use explicit argument arrays (`exec.Command("tool", arg1, arg2)`,
  `Command::new("tool").arg(...)`, `subprocess.run([...], shell=False)`), never `sh -c`,
  `cmd /C`, or `shell=True` with user input.
- Check flag injection: user-controlled positional arguments starting with `-` (e.g.
  `--upload-pack=...`) require `--` separator or strict allow-list validation.

### SSRF — Server-Side Request Forgery (CWE-918)
- Inspect every outbound HTTP, gRPC, webhook, image-fetch, PDF-render, or callback client
  whose URL, host, port, or path segment is influenced by external input.
- Verify:
  1. Strict scheme allow-list (`https://` only, or `http`/`https` where required — never `file://`, `gopher://`, `dict://`).
  2. Host/domain allow-list where possible, OR resolved-IP validation blocking loopback
     (`127.0.0.0/8`, `::1`), link-local / cloud metadata (`169.254.169.254`, `169.254.0.0/16`,
     `fd00:ec2::254`, `fe80::/10`), RFC 1918 private ranges (`10/8`, `172.16/12`, `192.168/16`),
     CGNAT (`100.64/10`), and IPv4-mapped IPv6 (`::ffff:127.0.0.1`).
  3. **DNS rebinding defense:** validate the resolved IP inside the dialer (`DialContext`),
     not only before calling `http.Client.Do` (which performs a second DNS lookup).
  4. **Redirect defense:** re-validate every `3xx` redirect target or disable auto-redirects.

### Path Traversal & Archive Extraction (CWE-22)
- Check file reads/writes, static asset handlers, exports, log readers, and archive
  extractors (`zip`, `tar`, `gzip`).
- Verify paths are cleaned, canonicalized (`filepath.EvalSymlinks` / `std::fs::canonicalize`),
  and proven to stay inside the intended base directory (`strings.HasPrefix(clean, base + sep)`
  or `Path::starts_with`), rejecting `..`, absolute paths, NUL bytes, and symlink escapes
  (Zip Slip / Tar Slip).

### Template Injection, XSS, Deserialization, XXE & ReDoS
- **SSTI (CWE-1336):** untrusted strings passed as template source (`text/template`, Jinja2,
  Handlebars, Freemarker) instead of template data.
- **XSS (CWE-79):** raw HTML sinks (`innerHTML`, `dangerouslySetInnerHTML`, `{@html ...}`,
  `v-html`, `template.HTML`, `|safe`), `javascript:` URLs in `href`/`src`, or unescaped JSON
  inlined into `<script>` tags.
- **Unsafe Deserialization (CWE-502):** Java `ObjectInputStream`/Jackson default typing,
  Python `pickle`/`yaml.load` (use `yaml.safe_load`), PHP `unserialize`, Ruby `Marshal`.
- **XXE (CWE-611):** XML parsers (Java `DocumentBuilderFactory`, `SAXParser`, `XMLInputFactory`,
  `libxml2`) must disable external entities and DTDs (`disallow-doctype-decl`).
- **ReDoS (CWE-1333):** nested quantifiers `(a+)+`, overlapping alternations `(a|aa)+`, or
  user-supplied regex patterns compiled with backtracking engines (JS/Java/Python `re`/PCRE)
  on unbounded input. Prefer linear-time engines (Go `regexp`, Rust `regex`, RE2) or cap input length.

---

## 2. Authentication, Authorization & Multi-Tenant Isolation

Taint tracing misses absent controls. Inspect every router, middleware stack, DAO, cache
layer, and async consumer.

### Route & Middleware Coverage (CWE-306, CWE-862)
- Enumerate every HTTP/gRPC route and WebSocket upgrade handler. Confirm auth middleware is
  attached at the router group level and no newly added or refactored route fell outside it.
- Verify auth executes **before** DB reads, expensive computation, or side effects.
- Check internal/admin/metrics/debug/pprof/Swagger routes: ensure they are either bound to
  an internal-only listener or protected by strong service-to-service auth, never left open
  on the public ingress.
- Flag dev shortcuts (`if env == "dev"`, bypass headers, fallback admin credentials) that
  could activate via misconfiguration.

### Object-Level & Function-Level Authorization (IDOR / BOLA CWE-639, BFLA CWE-285)
- **BOLA / IDOR:** for every endpoint accepting an entity identifier (`id`, `playerId`,
  `walletId`, `orderId`, `documentId`), verify the query or service checks ownership against
  the authenticated principal (`ctx.UserID`, `ctx.BrandID`, `ctx.TenantID`), not merely
  whether the caller is logged in.
- **BFLA:** verify privileged mutations (approve, refund, adjust balance, export PII, manage
  roles/keys, delete) enforce explicit role/permission claims server-side — not only UI hiding.
- **Mass Assignment (CWE-915):** verify request decoders bind into explicit DTO structs with
  allow-listed fields, never directly onto DB models containing `role`, `isAdmin`, `balance`,
  `status`, `brandId`, or `tenantId`.

### Multi-Tenant Isolation (Every Layer)
Verify tenant boundaries across ALL persistence and messaging layers, not just HTTP handlers:
1. **DAO / SQL queries:** every read, update, and delete on shared tables scopes by
   `brand_id` / `tenant_id` (and `user_id` where object-owned) sourced from the verified
   auth context — never solely from an untrusted request body/query param unless validated
   against the caller's authorized tenant set.
2. **Multi-tenant DB connectors:** when routing to per-tenant schemas/databases (e.g.
   `pr_bo_{brandId}`), verify `brandId` is strictly validated (numeric/allow-listed) and
   bound to the authenticated caller so one tenant cannot switch connectors.
3. **Cache keys (Redis / in-memory):** confirm cache keys include the tenant/brand/user
   namespace (`{env}:{brand_id}:{entity}:{id}`). A key like `player:123` or `config:limits`
   shared across tenants causes cross-tenant data leakage or cache poisoning.
4. **Kafka / SQS / Queue consumers:** confirm consumers validate message `brand_id`/`tenant_id`
   consistency before mutating state and never fall back to a default tenant when the header
   or field is absent.

---

## 3. Business Logic & Concurrency Safety

Financial, gaming, ledger, quota, and approval workflows fail under concurrency even when
every query is parameterized.

### Financial, Balance, Wallet, Deposit & Withdrawal Races (CWE-362, CWE-367)
- **Check-then-act / TOCTOU:** flag patterns that `SELECT balance`, check `balance >= amount`
  in application memory, and later `UPDATE wallets SET balance = balance - ?` without a
  row-level lock or atomic guard. Two concurrent requests both pass the check and double-spend.
- **Required defensive patterns:**
  - Atomic conditional update: `UPDATE wallets SET balance = balance - ? WHERE id = ? AND brand_id = ? AND balance >= ?` and verify `rows_affected == 1`, OR
  - Transaction with pessimistic lock (`SELECT ... FOR UPDATE`) or optimistic version check
    (`WHERE version = ?`) at an appropriate isolation level, with a consistent lock ordering
    to prevent deadlocks.
- **State-machine transitions:** verify withdrawal/refund/bonus-claim status transitions use
  compare-and-swap (`WHERE id = ? AND status = 'PENDING'`) so a request cannot be approved,
  settled, or refunded twice concurrently.

### Idempotency & Replay Safety (CWE-294, CWE-841)
- Verify payment callbacks, webhooks, deposit/withdrawal APIs, and Kafka consumers enforce an
  idempotency key (unique DB constraint on `(brand_id, provider, external_tx_id)` or
  `idempotency_key`), not an in-memory map or a racy check-before-insert.
- Verify webhook/callback signatures include a timestamp tolerance window (e.g. ±5 minutes)
  and reject replayed nonces/transaction IDs.

### Money Precision & Numeric Boundaries (CWE-681, CWE-190)
- **Float precision hazard:** flag `float32`/`float64`/`Number` arithmetic on currency
  amounts, balances, exchange rates, or fees. Require integer minor units (`int64` cents) or
  fixed-point decimal types (`shopspring/decimal`, `BigDecimal`, `rust_decimal`).
- **Negative / zero / overflow amounts:** verify amounts reject `<= 0`, NaN/Inf, absurd
  upper bounds, and integer overflow on `amount * quantity` or `balance + credit`.

---

## 4. Cryptography, Sessions & Secrets

### Secrets & Sensitive Data Hygiene (CWE-798, CWE-532, CWE-209)
- Flag hardcoded credentials, API keys, private keys, signing secrets, or DB DSNs with
  passwords in source, tests, Dockerfiles, Helm values, or CI files.
- Flag dev-secret fallbacks (`os.Getenv("JWT_SECRET")` defaulting to `"dev-secret"`).
- Audit structured logs, error wrappers, panic/stack handlers, tracing spans, and Prometheus
  metric labels for leaked `Authorization` headers, cookies, JWTs, API keys, passwords,
  payment PAN/CVV, or raw request bodies.
- Verify API error responses return safe codes/messages to clients while keeping SQL errors,
  stack traces, and internal hostnames strictly in server-side logs.

### JWT & Session Validation (CWE-347, CWE-613, CWE-384)
- **Algorithm pinning:** reject `alg: none` and enforce an explicit expected algorithm list
  (`RS256` / `ES256` / `EdDSA`). Never let an asymmetric public key be used as an HS256
  HMAC secret (algorithm confusion).
- **Mandatory claim checks:** verify `exp`, `nbf`, `iss`, `aud`, and signature verification
  are enforced on every token parse (never decode claims with `ParseUnverified` for auth).
- **Key & session lifecycle:** check `kid` header lookup is safe (no SQL/path injection via
  `kid`), session IDs rotate on login/privilege change, and logout/revocation invalidates
  server-side session state or refresh tokens.

### Cryptography & Randomness (CWE-327, CWE-330, CWE-295)
- **CSPRNG only:** flag `math/rand`, `Math.random()`, `random.random()`, or `new Random()`
  for tokens, reset codes, session IDs, nonces, or salts. Require `crypto/rand`,
  `crypto.randomBytes`, `secrets`, or `OsRng`.
- **Password hashing:** require Argon2id, bcrypt, or scrypt with per-password salt; flag
  MD5, SHA-1, plain SHA-256, or reversible encryption for passwords.
- **Symmetric crypto & TLS:** flag ECB mode, static/reused IVs/nonces, unauthenticated
  encryption (CBC without HMAC/AEAD), non-constant-time secret/HMAC comparisons
  (`subtle.ConstantTimeCompare`), and disabled TLS verification (`InsecureSkipVerify: true`,
  `rejectUnauthorized: false`, `verify=False`).

### Cookies, CORS & CSRF (CWE-352, CWE-614, CWE-942)
- **Cookies:** session/auth cookies require `HttpOnly`, `Secure`, and explicit `SameSite`
  (`Lax` or `Strict`; `None` only with `Secure` and explicit justification).
- **CORS:** flag `Access-Control-Allow-Origin: *` combined with
  `Access-Control-Allow-Credentials: true`, or blind reflection of the request `Origin`
  header or weak suffix matching (`strings.HasSuffix(origin, "example.com")` matches
  `evil-example.com`).
- **CSRF:** any state-changing endpoint authenticated via cookies (rather than explicit
  `Authorization: Bearer` header) requires CSRF token verification or `SameSite=Strict` +
  `Origin`/`Sec-Fetch-Site` checks.
