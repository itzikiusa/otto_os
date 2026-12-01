# Dependency & Static Scanner Triage Guide

Automated scanners (Trivy, Opengrep/Semgrep, govulncheck, gosec, gitleaks) produce high-recall
signals mixed with unreachable library alerts and false positives. Never paste raw scanner
counts into an audit report without verifying reachability against the actual codebase.

---

## Triage Classification

Assign every triaged scanner alert one of four statuses with concrete evidence:

| Status | Meaning | Required Proof |
|---|---|---|
| **Confirmed Reachable** | Vulnerable symbol/sink is called on a reachable execution path under the deployed runtime/config. | Exact call chain `entrypoint (file:line)` → `vulnerable call (file:line)`, version confirmed in lockfile/Dockerfile. |
| **Mitigated / Unreachable** | Vulnerable package/function is unused, dead-code-only, test-only, or neutralized by runtime version or upstream guard. | Cite exact Go/Node/Java/OS runtime version, `go.mod`/`package-lock.json`/import grep showing zero production call sites, or the verified sanitizer/guard at `file:line`. |
| **Needs Verification** | Reachability depends on runtime config, feature flag, or deployment environment not present in the repo. | Name the exact question and where to verify (Helm values, Prod env var, Cloudflare rule). |
| **False Positive** | Scanner pattern misread safe code (e.g. parameterized query flagged as SQLi, mock fixture flagged as secret). | Quote `file:line` proving why the pattern is benign, and recommend targeted suppression hygiene if recurring. |

---

## Tool-Specific Verification Steps

### 1. Trivy (SCA / Container / IaC CVEs)
1. **Lockfile & base image check:** confirm the vulnerable package version actually ships in
   production (not a `devDependency`, test-only module, or multi-stage build-stage image
   discarded before the final `FROM` stage).
2. **Stdlib / runtime CVEs (e.g. Go `stdlib`, OpenSSL, Node, JVM):** compare the CVE fixed
   version against the *actual* runtime built into the Dockerfile / CI / production image
   (not just `go.mod`'s minimum `go 1.xx` directive — check `toolchain`, Dockerfile `FROM`,
   and CI build image).
3. **Symbol reachability:** inspect the CVE advisory for the affected package/function (e.g.
   `net/http/httputil.ReverseProxy`, `x/crypto/ssh`, `tar.Reader`, specific MIME/XML parser).
   Search the codebase for imports and call sites of that symbol (both direct and via
   framework middleware).
4. **Upgrade path:** verify whether a patch/minor upgrade fixes it cleanly without breaking
   API changes, and note indirect dependency overrides (`replace` / `overrides` / `resolutions`)
   when the upstream wrapper has not bumped yet.

### 2. `govulncheck` (Go Call-Graph Reachability)
- `govulncheck` already performs call-graph analysis. Prioritize findings marked **called**
  over **imported** or **required** (module in `go.mod` only).
- For **called** symbols: inspect the exact call stack reported by `govulncheck`, confirm
  whether untrusted input reaches the vulnerable argument, and verify the deployed Go
  toolchain version matches the scanned version.
- For **required-only** findings: mark **Mitigated / Unreachable** if no production package
  calls the vulnerable symbol, while recommending a routine dependency bump to keep SCA clean.

### 3. Opengrep / Semgrep & `gosec` (SAST)
- Treat every rule hit as a **candidate sink**, never an automatic finding.
- Open the exact `file:line` and read callers at least 2–3 frames up:
  - **SQLi rules (`G201`/`G202`, `sql-injection`):** check whether the interpolated fragment
    is a compile-time constant / allow-listed column name or attacker-controlled data.
  - **Command exec rules (`G204`):** verify whether binary and args are fixed constants or
    tainted; check for `--` flag injection if user strings are passed as positional args.
  - **Integer conversion rules (`G115`):** check whether upstream bounds checks already
    constrain the range before the cast, or if negative/huge values from requests can wrap.
  - **Weak crypto/RNG (`G401`, `G404`, `G501`):** distinguish security-bearing uses (tokens,
    keys, passwords, signatures → High/Critical) from non-security uses (cache sharding,
    jitter, non-adversarial checksums → Verified-Safe / Low).
  - **TLS skip-verify (`G402`):** verify if reachable in production code or strictly guarded
    behind test-only files (`*_test.go`, `//go:build test`).

### 4. Gitleaks (Secret Scanning)
1. **Live vs fixture check:** inspect the matched line and surrounding context. Distinguish
   real credentials/keys (API keys, JWTs, DB passwords, private PEMs, webhook secrets) from
   test fixtures (`dummy_secret`, `example-token`, `REDACTED`, public keys/certs).
2. **Git history exposure:** if a real secret appears in *current* files or *commit history*,
   removing the line alone is insufficient — mark as **Critical/High** and require immediate
   **credential rotation + revocation**, followed by secret-store migration (Vault/AWS
   Secrets Manager/Keychain) and history cleanup if policy requires.
3. **False-positive hygiene:** when a test fixture triggers gitleaks repeatedly, recommend
   clearly synthetic dummy formats (`test-placeholder-not-a-secret`) or scoped `.gitleaksignore`
   entries with a justification comment — never broad path exclusions over production code.
