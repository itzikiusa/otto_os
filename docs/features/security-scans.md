# IDE security scans

Otto runs Trivy, Opengrep, and (opt-in) Nuclei against local named IDE projects. A project can span several
folders. They share one settings record, one scan history and one queue entry.

## Scan a project

Select a named local project in the IDE and open **Security** from the toolbar.
Select **Scan now**, or open **Settings** to choose checks, excludes and resource
limits. Use **Scan options** to choose repositories for the next scan and
inspect installed scanners. The repository list inside the report shows the
folders included in that saved scan. If an included folder later becomes
unavailable, **Repository scope changed** warns that the remaining counts
are incomplete. The folder shows **unavailable** in place of a zero. The
CI export also marks this case incomplete.

Enter a five-field cron and an IANA timezone to schedule scans. Select
**Preview next runs** to see the next five occurrences. Clear the cron field
and save to disable it. Otto's scheduled-task supervisor serves the latest
missed occurrence when it wakes after sleep.
For legacy projects without an owner, scheduled scans run as the person who
saved the schedule. Re-save any older schedule on an ownerless project to
activate it under your account.
Settings saved in another window show here too. If you are editing them, your
edits stay and a line offers **Load saved version**; saving replaces the other one.

Choose a saved scan in **Report**. The list puts higher priorities first.
Select a priority or category to narrow the list. **Filters** includes grouping
on phones and options for fixes, repositories, relevance and evidence.
Expand a row to inspect locations, code and suggested fixes. When a group
has different fixes, Otto lists them next to the relevant locations.

## Review saved findings

The report selector counts saved occurrences. A group collects occurrences
under the selected grouping, such as a rule or a package. Expand the group
to see the individual locations. The toolbar shows how many groups and
occurrences match the current filters. Neither number counts confirmed
incidents. Expand **Showing … groups** to compare saved, loaded and matching
counts across all pages. A removed folder can leave fewer loaded rows than
saved rows. Only loaded rows contribute to review totals. Open and reviewed
add up to the total for each view. Reviewed includes both **In progress** and
**Not relevant**. False positives are a subset of **Not relevant**.

For example, 19 groups with one occurrence each and one group with eight
occurrences make 20 groups and 27 findings. Expanding the larger group shows
distinct recorded locations and fixes, then the evidence, fix and review
state for each occurrence. Selecting the group selects only its open rows.

**Unrated** means the report supplied no recognized severity. A reported fixed
version or a dependency match can still be present.

- **Low confidence** means the match needs review. Severity describes the
  potential impact if the issue is confirmed. Otto labels the standard
  gosec review reminder **Guidance** and excludes that reminder from
  **Fix available**. A specific fix or a reported upgrade still qualifies.
- Use `id:CWE-79` or `id:CVE-2099-10000` for an exact identifier in saved
  rule, CVE or CWE fields. Ordinary text search also checks descriptions and
  paths. Both run locally without a model request.
- **Filters → Hide severities** remembers the excluded levels for this project
  on this device. Hiding a level removes those occurrences from bulk selection.
  The summary and exports retain the full report. Remove a filter chip or
  reset filters to see the hidden rows again.
- A test file, test helper or fixture label describes the path. Confirm the
  context before dismissing a finding. For a Git history match, check the
  commit shown beside the location. **View current code** reads today's
  checkout. A renamed or removed file can be missing there even though the
  report records the old location.
- Suppress one or several findings with a reason. Check **Mark as a false
  positive** only when the report is wrong. Accepting the risk or deciding
  the issue is irrelevant also removes it from the open queue. Only an
  explicit false-positive decision contributes to that count.
- Reviewed findings stay out of the default results and editor diagnostics.
  Choose **Include reviewed findings** and use **Review status** to see
  **In progress**, **Not relevant** or the **False positives** subset.
  Use **Restore finding** to reopen an occurrence. A conflict leaves the
  whole batch unchanged. If a bulk update conflicts or its response is lost,
  Otto requests the latest report and keeps only still-open selections.
  Check the refreshed list before retrying. Otto never replays the write.
- Open **Review history** on an occurrence to see the recorded decisions,
  who made them, when, why and where they apply. **Load older changes**
  retrieves another 40 at a time. Earlier decisions may lack a recorded
  author or timeline. A linked PR records the reviewer's decision. Otto
  does not infer that the PR is still open or has merged.
- In **Review history**, choose **Record decision…**. **Confirmed** keeps the
  item open. **Accepted risk** and **Duplicate** take it out of the open
  queue. Explain the decision and identify the original item for a duplicate.
  Only explicitly flagging an incorrect report counts it as a false positive.
  [Decision and export mapping](../testing/review-decision-lifecycle.md)
- To revisit an open item later, choose **Set review date…**, give a reason
  and pick a future day. Otto treats it as **Not relevant** until midnight
  on that date in the time zone where you set it. The first project review
  read or change after the deadline reopens it and records the expiry.
  **Restore finding** also works before that date.
- The Markdown and JSON reports count **In progress** separately. Actionable
  rows must be both open and applicable. False positives are already included
  in the suppressed count. SARIF retains the review label without treating a
  linked PR as a suppression. Importing a label never changes your decisions.
- On new local source reports, a unique unchanged reported span can keep its
  decision when other lines move. Changes to the span or reported evidence
  can bring it back. Missing or ambiguous spans stay specific to that report.
  Dependency decisions include the reported version when available. New
  decisions on imported and older reports without occurrence keys stay
  specific to that report. Existing project suppressions retain their
  original scope until restored. Matching cannot establish that two
  different pieces of code behave the same.
- **Follow up…** prepares an editable draft. Add a Jenkins build reference,
  create a Jira issue, or choose a matching Git repository in this workspace
  to prepare a pull request from an existing branch. Check the destination
  and draft before sharing it. The draft omits source, paths, scanner messages
  and build logs. A PR created here marks the occurrence **In progress**.
  Otto records the PR reference without polling for a merge or close.
- Choose a Jira project and issue type to check the fields required for
  creation. This check sends the project and type without the draft.
  If the issue needs fields Otto cannot fill, choose another type or
  use **Copy draft** and create it in Jira. If the preview is unavailable,
  Otto checks the fields again during submission. Confirm the account,
  destination and draft before creating the issue.
- To return to a Jira issue, open **Follow up…** on the same finding in
  the same saved report. Choose **Jira issue** and the same account.
  Otto remembers the link for your user on this Otto server. Other reports,
  accounts and servers have separate records. Editing the draft leaves the
  issue unchanged. **Check issue status** asks Jira for the current status
  without changing your review. A missing or inaccessible ticket keeps its
  saved link.
- If Otto loses the reply after you confirm creation, **Recheck Jira receipt**
  reads the local record. Check the project in Jira before trying again.
  If the issue exists, enter its key and choose **Link existing issue…**.
  Otto checks it with Jira and saves the link locally. If you found no issue,
  recheck the receipt after five minutes. **Review retry…** asks for a fresh
  confirmation because the first attempt may have succeeded.
- **Set baseline** keeps a completed report for comparison. Each finding shows
  whether it existed in the preceding scan or baseline. **Ask an agent to fix**
  opens a draft in the IDE agent composer.

Use **Import SARIF** and **Export SARIF** to exchange SARIF 2.1.0 results.
Imports use project-relative file locations. The [IDE security API](../contracts/api.md#ide-project-security-scans)
describes the settings and scan routes.

## Check the age of a saved report

Expand the report’s repository list and look under **Saved versions**.
The source identifies a manual run, a scheduled run or an import. Each
recorded scanner has its own version, update time and last check. **Scan
options** shows the versions installed today. Changing reports keeps those
two histories separate.

A scanner update time cannot establish which rule package or advisory
revision a producer used. The current saved record lacks those identifiers
and refresh times, so the panel marks them unavailable. Missing dates and
an offline refresh give no assurance that the data is current. See the
[report freshness requirements](../testing/saved-report-freshness.md).

## Read coverage for a saved report

Expand the repository list on a completed report. **Reported findings**
counts visible rows. A zero here does not establish that a producer ran
on every language. When the report records its repository paths, choose
**Open coverage JSON** to read a separate producer-supplied record of
requested checks. The file stays in this view. Closing the section, changing
reports or choosing **Clear** removes it. This view cannot certify that an
external producer listed every requested check.

A version 1 file for a single-repository report could contain the following.

```json
{
  "version": 1,
  "report": "example-report-id",
  "rows": [
    { "repository": "/work/app", "language": "Go", "family": "sca", "producer": "Example", "version": "1.0", "status": "complete", "findings": 0 },
    { "repository": "/work/app", "language": "Java", "family": "sca", "producer": "Example", "version": null, "status": "unavailable", "findings": null }
  ]
}
```

The report ID and repository paths must match the saved report. Include
each requested repository, language, family and producer combination once.
Families are `sca`, `sast`, `dast`, `secrets`, `configuration`, `history`
and `edge`. A `complete` or `partial` result needs a producer version and
a nonnegative count. For `unavailable`, `skipped` and `failed`, use null
for the count and provide the version if known. Files can be up to 16 MiB.

**Incomplete in this file** filters the checks listed in the coverage file.
Zero incomplete checks can still accompany a partial report if the file
omits a language or manifest. **Export coverage JSON** saves the
full list of recognized fields, including repository paths. Check those
paths before sharing the file. This action leaves the original report
and its review decisions unchanged.

## Compare saved reports

Open the report you want to keep, then choose **⋯ → Compare with SARIF…**.
Select a local SARIF 2.1.0 file up to 16 MiB. Otto fetches the entire saved
report, including reviewed rows. A local worker compares the documents without
uploading the selected file or changing the review queue.

- **Saved only** and **File only** list references present on one side.
- **Same line** groups unresolved overlaps and explains whether the producer,
  rule or position differs. Check the original reports before deciding that
  two labels describe the same problem.
- **Matched** pairs precise references and shows the priority, suppression
  and repeated occurrence count on each side.

Check the revision warning first. A missing revision, partial export or
unsupported root limits the comparison. Current Otto exports lack repository
provenance. A match describes the recorded locations and cannot establish
equivalent coverage. Use the [offline comparison](../testing/compare-review-reports.md)
when you have verified repository and revision identifiers for each side.

Open **Explain difference** under **Saved only** or **File only**. Enter
a reason, an explanation and a reference to supporting evidence. You can
assign a follow-up owner. Keep the reason unresolved for a hypothesis.
**Documented** records the reviewer's explanation. It leaves the original
finding and your review decisions unchanged.

Use **Export notes** before closing and check the download finished.
The JSON contains project paths, rule identifiers, positions, report
fingerprints and your entries. Keep it private. **Load notes** accepts
up to 16 MiB and requires both original reports to match byte for byte.
If your browser cannot verify the two files, comparison stays read-only.

Imports display the producer, version and column when provided. Search by
producer or an exact location such as `labels.ts:6:47`. The import summary
accounts for duplicates and separates passes, inapplicable checks, purely
informational records and absent baseline items from current findings.
Unsupported locations and incomplete runs leave a persistent coverage warning.
A counts-only CI check reports these as incomplete even when zero rows remain.
Try the [small lint example](../../examples/security-review/lint/README.md)
to see how two warnings at different columns of the same line are preserved.

**How an import is accounted for.** Every received result is saved, merged
as a duplicate location, excluded as a non-finding (pass, not applicable,
informational or absent from the baseline) or counted as an unsupported
location. If the numbers don't add up, the summary names the rows not
accounted for. An import with unsupported locations, an incomplete run or
unaccounted rows is saved as incomplete, and a CI status check reports it as
incomplete even when no findings are open. Importing a file again — including
Otto's own export — creates a new report and keeps the earlier one and its
decisions. Rows keep the original producer and version; Otto's export does
not yet carry repository or revision identity, so comparisons show the
revision as unverified.

**Size limits.** One import holds at most 10,000 findings and 16 MiB of
JSON. A report with one finding more, or a larger file, is refused as a whole
with an explicit message and nothing is saved; earlier reports are unchanged.
Duplicate locations count toward the 10,000 before they are merged;
non-findings do not.

Expand a row to read the report’s meaning, its limits and a suggested
next decision. Confidence is separate from severity. Only an explicit
low-confidence label supplies confidence here. A group may contain a mix
of open, dismissed and linked occurrences. The report has no owner field.

Choose a saved file location to open its reported line and, where supplied,
column. Otto checks the original project root and uses an existing editor
buffer, including unsaved edits, when available. For a missing file,
unavailable position or access error, the report stays visible with a retry
action. A renamed file is never guessed from another repository. Historical
locations refer to an earlier revision. Opening the current checkout does
not reconstruct that revision.

When you open a file, a trace location, a fix draft or an existing linked PR,
reopen Security to return to the previous occurrence. Otto keeps one return
position in memory. It leaves the current view alone if the report changed or
the occurrence is no longer visible.

## Save and share report views

A **saved view** filters an existing report for one project on
this device. It changes only which rows you see. A **CI policy** is a
separate version 1 file managed by the build team. It evaluates exported totals and
can change the build status. **Detection rules** belong to the producer
and depend on the producer and version recorded with the report. The
saved view editor cannot create those rules.

On a completed report, expand **Saved views** and choose
**New view**. Combine severity, category, relevance and evidence. For
example, choose **Dependencies** and **Missing call or flow evidence** to
collect package matches that need context. Choose **More conditions**
to filter by producer, repository name, path context, exact package,
exact rule or advisory identifier, or review state.

- To review test paths for one producer, select that producer and choose
  **All test paths**. Labels use path conventions. They make no judgment
  about whether a finding matters.
- Producer uses the original tool name for an imported report. A missing
  tool name stays missing. Repository name matches the last folder name
  across roots. Use **Filters → Repository** for an individual root.
- Names and identifiers match exactly, including case. A missing field
  cannot satisfy a condition. Reports currently have no owner field.
- The default view counts open occurrences. **In progress** selects
  rows linked to a PR. **Not relevant** includes explicit false positives.
  **False positives** selects just those explicitly marked as such.

The preview counts occurrences across every page. Rows outside the
conditions, rows missing a required field, hidden severities and rows
with a different review status are counted separately. Each occurrence
is counted once. **Save view** keeps the current display, **Show** applies
the view and **Clear view** returns to defaults while preserving hidden
severities. **Duplicate** opens an independent draft. **Reset** on the
main toolbar also clears severity exclusions.

Choose **Versions…** → **Save current version** to keep a copy of this
project’s saved views on this device. Each version contains the view
names and filter conditions. Preview counts come from the report you
have open, so they can change when you select a different report.

**Restore version…** asks before replacing the saved views. Otto saves
any newer, unversioned views first. If local storage is full or another
window changed the collection, it stops the restore. The active filters,
report and review decisions stay as they were. Use **Show** to apply a
restored view. Deleting a view leaves copies in any versions you kept.
**Delete version…** removes the selected copy. Versions stay local to
the project and device. They do not enforce team policy.

**Export views** writes a local JSON file. Basic filters retain version 1.
Additional conditions use version 2. Review names, repository names,
packages and IDs before sharing. Full repository paths, search text,
report rows and review decisions stay out of the export. On another
project or device, choose **Import views…**, check the preview and choose
**Add new views**. Existing names are preserved. Rename conflicts before
importing if you want both versions. Invalid files leave your saved views intact.

Import [these five example views](../../examples/security-review/otto-review-rules.json)
to try the workflow. They separate low-confidence secret reports, missing
dependency or source evidence, incomplete traces and unrated results. These
views can overlap. A match makes no judgment about whether a report is correct.
Saved views filter existing results. For the current authoring limits by language,
see the [product decision register](../testing/report-policy-ownership.md#product-decision-register).

## Use counts in CI

In **Saved views → Compare CI policies**, people with MCP viewing access can
expand **Compare these counts with MCP**. The preview shows the current report’s
aggregate across all pages, including items hidden by display filters.
It makes no MCP call. Choose **Show report IDs** for the two arguments to
use in your client. The [MCP guide](mcp-control-plane.md#saved-review-counts)
explains access and how to compare this aggregate with the CI input.

Choose **⋯ → Export review counts (JSON)** on a completed report for a
small, unfiltered aggregate. The [Jenkins guide](../testing/security-review-ci.md)
covers thresholds, previous-report comparisons and incomplete reports. See
the [review workflow comparison](../testing/security-review-comparison.md)
for what the counts can tell you about quality and the
[benchmarks](../testing/security-report-scale.md) for measured performance.

## Review reachability

Choose **Review gaps** on a completed scan to see dependency and source findings
with missing, dependency-only or partial evidence. The count covers individual
occurrences across all relevance levels and respects **Show suppressed and in progress**.
The shortcut clears the other temporary filters and keeps your severity exclusions.
Selecting Secrets or another category without reachability clears the reachability filter.
The Needs review shortcut resets when the report is reopened.
Open **Filters → Reachability** to narrow results. A group marked **Mixed evidence**
has different results across locations. Expand the group and check each occurrence.

- **Dependency only** means the scanner identified a dependency. For Go,
  a `go.mod` entry identifies a module, which can contain several packages.
  The module version alone cannot establish which packages the application uses.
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
- **Source location** with **No flow trace** means the report identifies a
  file and line but lacks a trace. **Package and version** with **No call
  evidence** identifies the dependency without establishing a call path.
  A failed Go package load leaves Go coverage incomplete. Expand **Show
  diagnostic** to read the recorded reason. Other engines may still have
  supplied results.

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

An open set-up follows targets and accounts saved, confirmed, tested or deleted
in another window (`resource_changed`, kind `security_target`). Your picks and
half-filled form stay: a notice says when the saved target or account changed
and offers **Show saved version**; a picked target that was deleted leaves the
set-up and is named.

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
to the project's folders; it follows runs and targets while the page is open.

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

When a scan includes tests, development dependencies count too, including those in
pnpm lockfiles. Otto then also matches npm, pnpm, Yarn, Python, Rust and Go lockfiles
against its own offline list of CVE records that name a package (`otto-advisories`).
That list is a snapshot shipped with Otto, so it is as old as the installed version.
For Go, `govulncheck` marks a vulnerable package that your build doesn't contain as
unreachable. This holds for the build it checked, not for other platforms or build tags.

Otto then reads the code around each source-code finding. It follows request input
through calls, checks and helpers, and into other files where it can. It drops a
finding it can prove safe. When a rule matched only the shape of a line, such as a file
opened with a variable name, a checksum that uses MD5, or a cookie sent with an outgoing
request, the finding becomes **low confidence** and says why. Low-confidence findings
stay in the report and its exports. A second engine that follows the data to the same
line brings the finding back to normal confidence.

Findings in test files, and source rules that are wrong too often on real Go and JavaScript
projects, are low confidence as well. For Go, a rule of another engine is shown by default only
with a good record there, or when it covers a serious weakness such as SQL injection. A GitHub
Action from another owner that is used by tag is shown once per project, at its first use;
repeats, and GitHub's own actions, are low confidence. The report opens on **Actionable**; choose
**All** to see everything.

Expect wrong findings on real code. Review a finding before you change anything because
of it. An empty report means that Otto found nothing, not that the code is safe: it
doesn't look for every kind of weakness, and input that passes through a library,
another service or stored data can be lost.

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
the engine runs at background priority with a sampled 1 GiB RSS limit and a
600-second time limit for each scanner run. Opengrep gets one worker for every four
processor cores, up to four and as far as the memory limit allows (256 MiB each); the worker
count in project settings is the minimum. If the workers together reach the memory limit,
Opengrep runs once more with the configured count, and if that is still too much, without
files over 64 KiB. Otto's own code checks read those files in any case. Change the worker count, memory limit or
timeout in project settings. Cancelling a scan stops the scanner's process group.

Opengrep leaves out minified and bundled JavaScript (files of 8 KiB or more that are almost
entirely very long lines of code), because its rules run out of time there one after another.
Otto's own code checks still read those files.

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

## Assign a review and return to it

Open an occurrence in a saved report and choose **Review task…**, then
**Assign reviewer** or **Edit assignment**. Enter the exact username of an
active Otto user who has **Agents Edit** and can already open this saved report.

You can set a deadline, snooze the reminder or leave a short handoff note.
Project reviewers can see the assignment and note. Leave out private data.
Choose **Save assignment** and check the recipient before confirming a
handoff. An assignment leaves the review decision unchanged.

Open a due reminder from the bell to return to its report. Another project
can stay active in the IDE. If someone changes the assignment, reload the
current details before editing. An old reminder can expire after a change.
The [decision table](../testing/review-decision-lifecycle.md) describes how
review outcomes affect the queue and exports.
