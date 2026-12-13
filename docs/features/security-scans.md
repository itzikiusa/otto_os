# IDE security scans

Otto runs Trivy, Opengrep, and (opt-in) Nuclei against local named IDE projects. A project can span several
folders. They share one settings record, one scan history and one queue entry.

## Scan a project

Select a named local project in the IDE and open **Security** from the toolbar.
Select **Scan now**, or open **Settings** to choose checks, excludes and resource
limits. Use **Scan options** to choose repositories for the next scan and
inspect installed scanners. The repository list inside the report shows the
folders included in that saved scan.

Enter a five-field cron and an IANA timezone to schedule scans. Select
**Preview next runs** to see the next five occurrences. Clear the cron field
and save to disable it. Otto's scheduled-task supervisor serves the latest
missed occurrence when it wakes after sleep.
For legacy projects without an owner, scheduled scans run as the person who
saved the schedule. Re-save any older schedule on an ownerless project to
activate it under your account.

Choose a saved scan in **Report**. The list puts higher priorities first.
Select a priority or category to narrow the list. **Filters** includes grouping
on phones and options for fixes, repositories, relevance and evidence.
Expand a row to inspect locations, code and suggested fixes. When a group
has different fixes, Otto lists them next to the relevant locations.

Open
a finding's file, suppress it with a reason, or restore it from **Show
suppressed**. Select **Set baseline** to keep a completed scan as a reference.
Each finding shows whether it existed in the preceding scan and whether it
appears in the baseline. The latest unsuppressed file findings also appear in
Problems and the editor gutter. **Ask an agent to fix** opens a draft for
review in the IDE agent composer.

Use **Import SARIF** and **Export SARIF** to exchange SARIF 2.1.0 results.
Imports use project-relative file locations. The [IDE security API](../contracts/api.md#ide-project-security-scans)
describes the settings and scan routes.

## Review reachability

Choose **Review gaps** on a completed scan to see dependency and source findings
with missing, dependency-only or partial evidence. The count covers individual
occurrences across all relevance levels and respects **Show suppressed**.
This clears other filters. It does not start another scan or change priority.
Open **Filters → Reachability** to narrow results. A group marked **Mixed evidence**
has different results across locations. Expand the group and check each occurrence.

- **Dependency only** means the scanner identified a dependency. Check the deployed version,
  runtime provider and wrappers. An import alone cannot settle which implementation runs.
- **Symbol called** shows the path from the caller to the affected Go symbol.
- **No call in build** keeps the issue in the actionable list and lowers its
  priority by one level, for example Critical to High. This requires a successful
  Go symbol scan matching the advisory, module and version in this root.
  Different build tags, dynamic dispatch and other deployments can change the
  result. Review the upgrade even when no call was found.
- **Flow reported** lets you open each reported source location in the IDE.
  This can include intermediate helpers in an HTTP, query or logging path.
  Otto shows the steps supplied by Opengrep or a SARIF thread. It cannot fill
  in missing wrappers or infer runtime execution. A partial trace is labelled.
- **Not assessed** means no usable evidence was available. Check for skipped
  scanners and rerun older scans to obtain current evidence.

### Following a trace into another repository

Native source scans process each repository separately. A sibling checkout
or a matching dependency name alone provides no evidence of a call.
For an imported SARIF flow, the report must identify the primary location and
each step using the same project folder order as the IDE (`ROOT_0` for the
first folder, `ROOT_1` for the second, and so on). Check the order before
importing. Choose **Filters → Reachability → Cross-repository trace** to
isolate these results. Otto shows the repository name on links to other folders. After
import, reordering folders preserves the link and removing a referenced
folder makes its link unavailable. No repository is fetched.

Search by symbol or file name. JSON keeps the evidence. SARIF includes complete
location paths and Markdown compares the original severity with the priority.

## Audit a running HTTP service (passive and opt-in active DAST)

This checks a running app's security headers and cookies with one request.
Code and dependency scans don't need it.

In **Security → Settings → HTTP audit & DAST**, pick the run configuration that
starts the app (a project with one shows its name), enter the URL it serves, for
example `http://localhost:3000/`, and select **Save**. Otto writes the URL into
that run configuration as the `OTTO_SECURITY_URL` environment override (you can
also set it there yourself). Nothing is sent yet: review the destination with
**Review and confirm**, then start the configuration. Public destinations require
HTTPS and an explicit public-target confirmation. A URL the audit refuses (a
login, a query string, a fragment, or plain HTTP to a public host) is reported
under the form. **Edit** beside a saved URL reopens the field; a changed URL
needs its own confirmation.

**Run passive audit** (the default) sends one HEAD request without credentials,
cookies, a query string, or a body. The audit stays at the confirmed URL and
checks the response's browser security headers and cookie attributes. The audit
stores rule descriptions and fix hints without saving cookie values. It uses a
ten-second deadline and the project scan queue.
Choose a URL that accepts unauthenticated HEAD requests and returns a success
status. If the URL redirects, confirm the final URL instead.

**Run active scan (Nuclei)…** (available from the **⋯** menu and the HTTP audit
settings panel once a target is confirmed and running) is an explicit per-scan
human opt-in. Before starting, Otto confirms what active scanning does (sending
test HTTP requests to the displayed target) and binds the request to that exact
confirmation (`run_config_id`, `url`, `confirmed_at`), re-verifying consent and
the live run configuration before enqueueing, on dequeue, and again immediately
before spawning Nuclei after binary and template preparation. On macOS, Otto
installs the latest ProjectDiscovery Nuclei release into
`<data_dir>/toolchains/security-nuclei/`, verifies its archive against GitHub's
published SHA-256 digest, and has Nuclei fetch templates into that engine
directory (never your home directory). Active scans run under the same resource
governor (CPU, RSS, worker count, wall-time limit, and whole-process-group
cancellation) and macOS Seatbelt with outbound traffic confined to an
`otto-netguard`-pinned loopback proxy for the single confirmed host and port.
Dev-safe defaults apply: approved HTTP exposure template suites only
(`http/exposures/configs`, `http/exposures/files`, `http/exposures/apis`, and
`http/exposures/logs` — missing suites fail closed rather than falling back to
the template root), severities `low` through `critical`,
DoS/fuzzing/intrusive/brute-force tags excluded, Interactsh disabled,
rate-limited to 20 req/s, and JSONL output streamed through an anonymous stdout
pipe where raw matched responses, extracted tokens, and URL query strings are
discarded in memory without writing a temporary report file to disk.

Enable **Include passive audit in scheduled scans** when confirming the URL to
allow future scheduled passive audits while the same configuration is running.
A changed URL, changed live configuration, or revoked confirmation prevents the
previous approval from being used. Scheduled source scans can proceed when the
service is unavailable.

### Scheduled active checks

Scheduled scans can also run the active Nuclei check, but only after you allow
it yourself. In **Settings → HTTP audit & DAST**, turn on **Also run the active
check on this schedule**. The confirmation names exactly what you allow: the
target URL and run configuration, the addresses it resolves to, the schedule,
the checks, and the date the approval ends. The line below the switch shows
the state: **On for … until …**, **Paused: …** with the reason, or **Off** with
the one condition that is missing.

The switch is available only when all of these hold:

- the target is confirmed with **Include passive audit in scheduled scans**;
- the target is `localhost`, `127.0.0.0/8` or `::1`, and resolves only to
  loopback addresses (other targets stay manual: an unattended scan must not
  touch another machine);
- a schedule is saved and runs at most once an hour;
- the saved run configuration is running;
- you are the person the schedule runs as (the project owner).

The approval is bound to the exact confirmed target, its addresses, the exact
saved schedule, the template policy of this Otto version and you, and it ends
after 30 days. Each scheduled run checks all of it twice: when the active part
starts and again right before Nuclei starts, after the binary, templates and
address lookup are ready. If anything changed — the target was re-confirmed or
its run configuration's URL edited, the schedule was changed or saved again,
the host resolves to another address, the run-as person changed or lost
access, the approval expired, or a new Otto version ships different checks —
the source checks and the passive audit still run, the active part is skipped,
and the approval is paused for good. The scan shows **Active checks skipped:**
with the reason, the switch shows **Paused**, the notification center shows one
notice, and the audit log records it. Turn the switch on again to allow the
current values. A stopped run configuration skips the active part without
pausing the approval.

Only a person signed in to Otto can turn the switch on or off: agent session
tokens, MCP credentials, share links and paired phones are refused on that
route. An agent session's credential is refused on every IDE route, so it cannot
change the schedule either; and any change to the schedule pauses scheduled
active checks, so nothing but the person can allow, extend or retarget them. If Nuclei fails or times
out on a scheduled run, the scan still completes with its other results and
shows **Active checks failed:** with the reason; the first failure of a streak
posts a notice. High or critical active findings post a notice too. Scan
history marks scheduled scans and scans where Nuclei ran.

## Security Review flow (authenticated testing of live targets)

The Security Review [Thread Flow](./thread-flows.md) (`/security`, preset
`security-audit`) reviews source code, and can also test running services
that you name and confirm. It logs in as test accounts you provide. Otto sends
every request itself: agents describe test cases, Otto checks them against the
confirmed scope and sends them, and agents never see a password or token. Any
provider can run the lanes. If a provider declines a lane, Otto records that
and the run goes on.

### Set up

In Threads, pick **Security Review** (or type `/security`) and select **Set up
review** in the composer. The set-up has three steps:

1. **Checks.** Source analysis, dependencies, secrets and infrastructure as
   code are on by default. Three live checks need a target: the route,
   auth and account matrix (on), Nuclei templates and the ZAP baseline (both
   off). Agent pentest lanes L1–L5 are on; **Business logic & races** is
   off and needs state-changing methods. Choose the source to scan (**This folder** or **The targets'
   repositories**) and what happens after the review: **Report only** (the
   default; the run is read-only and has no fix steps) or **Fix confirmed
   findings**.
2. **Targets.** Pick saved targets or add one: name, base URL, repository (a
   folder inside any of your workspaces' folders, or inside a repository
   registered in one; the field suggests each workspace's folder,
   **Browse…** opens in this workspace's folder or the folder already
   typed, and a refusal says what is allowed), environment (Local, Staging or Production;
   the form says what Production gets: GET, HEAD and OPTIONS at 1 req/s),
   allowed methods, requests per second, paths never to request (prefilled
   with `*/logout*`, `*/delete*`, `*/password*` and `*/reset*`) and
   behaviour that is expected by design (for example `HEAD 405` from a
   session guard). **Review and confirm** resolves the host and shows the
   addresses, methods and rate; **Confirm <host>** binds them.
3. **Accounts.** For each target, choose none, a **Login request** (method,
   path, JSON or form body template, where the token comes back, and how it
   is sent: `Authorization: Bearer`, a header or a cookie) or a **Static token
   or header**. You can add a main account and a second account for the
   cross-account checks. **Test login** logs in once and reports where the
   token was found and its kind (JWT or opaque), never the token itself.

The set-up ends on **What will be sent where**: each host and its addresses,
the methods, rate and budget, the account names and the engines. **Start
review** stays blocked, with the reason, while a picked target is unconfirmed
or a picked account cannot log in. Every request carries an
`X-Otto-Security-Review` header.

A failed action (save, delete, resolve, confirm, test login) shows its reason
inline next to the form or row it came from. The set-up is kept per
workspace as you leave it (step, picks, half-filled forms) across closing,
other pages and a reload; passwords and tokens you typed but did not save
are kept in memory only and must be typed again after a reload. The strip
shows the kept set-up ("1 target · 5 checks · report only"). **Launch** with
picked targets opens **What will be sent where** instead of starting: a
review of live targets starts only from **Start review**. A kept set-up
without targets launches as kept (its checks, report only or fix).

### Targets, confirmation and production

Targets belong to the workspace and are managed by a person: agents, MCP,
share and phone credentials get `403` on every target route (see
[Security review targets](../contracts/api.md#security-review-targets)). The
daemon (`otto-security` `review::targets`) enforces these rules:

- **Confirmation binds the resolved addresses for 30 days.** Each send
  resolves the host again and refuses an address outside the confirmed set.
  Editing the URL, the methods or private access clears the confirmation.
  Private (VPN or office) addresses need the explicit **allow them** box.
- **Safe methods by default.** Only GET, HEAD and OPTIONS are allowed unless
  you opt the target in to state-changing methods. The login request is the
  exception: it always uses the method you wrote for it.
- **Default limits.** A public target gets 3 requests per second, 2 at a time
  and 2,000 requests per run. A loopback or private-address target gets 20 per second, 4 at a time.
  Three 429 or 503 answers in a row halve the rate and pause for a minute.
- **Production** targets take safe methods only, at most 1 request per
  second, and never run Nuclei or ZAP. To confirm one, you type its host name.
- Only you can start a run that has targets, from your own credential on the
  Mac. A token from an agent, MCP, a share or a paired phone gets `403`.
  Every target must be in the workspace, confirmed and unexpired. The
  authorization text that each agent prompt states is written by the daemon
  from the stored confirmation.

### Logins

Account secrets (`{username, password}` or a static value) are stored in the
macOS Keychain. The database keeps only a reference, and no response returns
a secret. Otto logs in, keeps the token in memory, and logs in again on a
`401` (at most 3 times in 10 minutes). It never retries a failed login, to
avoid locking the account: the account is marked failed until you fix it.
Before a response reaches an agent, the request log or a report, Otto
redacts credentials, tokens and secret-named fields.

### What runs

A set-up with targets runs `security_scan → pentest → verify_findings`, then
the summary:

- **Scan.** First Otto's own checks run against each target, then agents map
  routes to code. D3 checks reachability and TLS. D4 audits headers, cookies
  and CORS, with and without the main account. D5 compares responses with no
  credential against the main account. D6 replays the main account's objects
  as the second account. D7 tries method tampering. D8 checks tokens (a
  stripped signature, `alg: none`). D9 runs Nuclei and D10 the ZAP baseline,
  both signed in as the main account. ZAP needs local `zap.sh` or Docker.
  Nuclei and ZAP pick their own requests, so they run only on a non-production
  target that is opted in to state-changing methods. Otherwise the Coverage
  section of the report records the refusal.
- **Pentest.** Each enabled lane is one agent with no shell. The lanes are
  access control, authentication and session, injection, server-side and
  files, exposure and configuration, and business logic. They follow the
  security-review skill's `references/pentest-checklist.md`, which is adapted
  from Strix. Agents read the code and call `otto.security_run_cases` (at most
  50 cases per call, their own run only). Otto chooses probe payloads from
  its own fixed, non-destructive catalog. A lane that declines or fails is
  recorded as "declined by <provider/model>" in the step and in Coverage. In
  this build, a declined lane is not run again.
- Every request is written to the run's redacted request log,
  `<data_dir>/otto-runs/thread-flow-evidence/<run_id>/security/requests.jsonl`.
  Findings cite request ids from this log.

### Triage and export

The triage step gives every finding a verdict: **Confirmed**, **Questionable**
or **Dismissed** (`ThreadFlowFinding.verdict`). Otto confirms some findings
itself when its own check's evidence is conclusive: a route that answers the
same without a credential, an object served to the second account, or a
forged token that is accepted. Such a finding stands unless the reviewing
agent dismisses it with a reason. If the summarizer declines, Otto builds the
summary from the records.

The Summary's **Export security report** menu downloads SARIF 2.1.0,
Markdown (the security section and its Coverage) or JSON
(`GET /thread-flows/runs/{run_id}/security/report?format=`). A dismissed
finding is exported to SARIF as a suppression. In the IDE, **Security** shows a
**Security reviews** line that links to recent review runs whose targets map
to the project's folders.

### Limits

- Run budgets, rate pauses and "login failed" stops are kept in memory, so a
  daemon restart in the middle of a run resets them.
- Without a second account, D6 is skipped and Coverage says so.
- A run that has no targets is a static review of the source only, as before.

## Coverage

| IDE language | Trivy dependency coverage | Opengrep static analysis |
| --- | --- | --- |
| Go | Go modules | Community security rules |
| Rust | Cargo lockfiles | Community security rules |
| JavaScript and TypeScript | npm, Yarn, pnpm and other supported lockfiles | Community security rules |
| Python | Supported pip, Poetry, Pipenv and uv dependency files | Community security rules |
| Java and Kotlin | Maven and Gradle dependency files that Trivy can resolve offline | Community security rules for both languages |
| C and C++ | Supported Conan lockfiles | Community C rules and a focused C++ unsafe-input check |
| .NET | Supported NuGet dependency files | Community C# rules |
| Zig | Package manifests outside Trivy coverage | Focused runtime-safety check |

Secret and infrastructure checks can report findings in any project. Trivy
also provides the optional license check. The existing IDE dependency
inspector gives you the manifest-level package and update view.

## Engine and resource limits

On macOS, Otto fetches the latest Trivy release into the IDE toolchain
directory and verifies the archive against the release asset's SHA-256 digest.
Otto checks for a release once per 24 hours. It downloads the public
vulnerability database separately from the source scan, verifies its OCI
layer digest, and caches the expanded database. The database can use about
2 GiB of disk, with additional space needed during a refresh. Temporary
downloads and raw reports are discarded after the run. The scan runs with
network access denied, reads the project and its required tool files, and
writes within the scan cache and output directories. It discards matched
secret text and snippets before saving findings.

Across projects Otto runs one scan at a time and waits for machine load and
memory pressure to fall before starting and between scan steps. By default
the engine runs at background priority with one worker, a sampled 1 GiB RSS limit and a
180-second timeout per folder. Change the worker count, memory limit or timeout
in project settings. Cancelling a scan stops the scanner's process group.

Remote SSH project scans and Java archive scanning are outside the current
coverage. Java archive scanning requires Trivy's separate Java index download.

## Incremental scans and measured resource use

Otto verifies Opengrep against the upstream release digest, refreshes its
community rules daily, and runs it offline. The selection favors high-confidence
community security rules. Source analysis covers files up to 256 KiB with a
five-second per-rule/file time budget. Remote rule options and cross-file mode
are disabled.

The result cache uses file contents, engine versions, rule and database
versions, and scan settings. For small Opengrep edits Otto scans changed files
and drops results from deleted files. Trivy reuses results for unchanged
content and reruns a full scan after changes. Broad edits, rule and ignore-file
changes, and a missing snapshot trigger full scans. Links to regular files
already included in the snapshot reuse those files’ digests. A changed or
deleted link triggers a full Opengrep scan when the project has an ignore file.
Links to other targets, unreadable files, and scopes beyond 100,000 files or
512 MiB bypass result reuse.

Measured on the Otto worktree on Apple Silicon with one engine worker. CPU
percentages are sampled relative to one core. The total includes cache lookup
and, for the first run, engine and rules or database preparation.

| Engine and mode | Engine wall time | Total wall time | Peak CPU | Peak RSS |
| --- | ---: | ---: | ---: | ---: |
| Opengrep 2.1.0, full | 23.082 s | 42.762 s | 99.9% | 186 MiB |
| Opengrep 2.1.0, one-file incremental | 0.683 s | 2.205 s | 96.0% | 94 MiB |
| Opengrep 2.1.0, unchanged cache | 0 s | 0.820 s | — | — |
| Trivy 0.76.2, full | 14.442 s | 64.421 s | 99.7% | 211 MiB |
| Trivy 0.76.2, unchanged cache | 0 s | 0.939 s | — | — |
| Otto HTTP audit, one loopback request | 0.002 s | — | — | — |

Each HTTP audit reads the current response. The loopback fixture measured
request and header analysis time. Per-audit CPU and RSS were unmeasured
because the audit runs inside the daemon.

```sh
CARGO_INCREMENTAL=0 cargo test -j 2 -p otto-security --lib live_incremental_engines_on_otto_worktree -- --ignored --nocapture
```

[Opengrep releases](https://github.com/opengrep/opengrep/releases) · [Community rules](https://semgrep.dev/p/default)

## Troubleshooting

- A queued scan may be waiting for another project or for the Mac to become idle.
- If the first launch reports a download error, check access to GitHub releases
  and GitHub Container Registry. Once an engine and database are installed,
  Otto can use them when an update service is unavailable.
- If the scanner reaches a resource limit, narrow the project folder set or
  add excludes for generated or vendored content.
- A finding may identify a file without a line number when the engine reports
  only the dependency or artifact location.

[Trivy filesystem reference](https://trivy.dev/docs/latest/guide/references/configuration/cli/trivy_filesystem/)
