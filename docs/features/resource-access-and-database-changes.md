# Resource access and reviewed database changes

Otto intersects three checks for a governed operation: the user's feature/page grant, access to the requested resource and child, and the operation on that child. Workspace membership remains an additional check for workspace resources. Granting a page does not grant its databases, MCP servers, AWS accounts or Kubernetes clusters.

## Set up access

1. As the owner, open Settings → Access groups. Create groups, add members, and optionally create named operation presets. Presets are copied into rules; editing a preset does not silently change existing grants.
2. Open the Access editor for a connection, MCP server, AWS account or Kubernetes cluster. Add group rules and individual user rules. Include `discover` for each visible scope, then select the permitted operations.
3. Specify exact child names when access is restricted. Blank/all children includes future children. An explicit deny wins over grants from any group or user, including direct user grants. Denying a user an operation therefore reduces inherited group rights.
4. Preview the selected user's effective access at the parent and child levels. For an existing resource in Legacy mode, review the before/after preview before enabling enforcement. Each policy save requires a fresh review token, including same-mode changes. If the destination changes, review again to compare the previous and current targets. The root account also sees safe endpoint labels where available.

New resources start enforced and private to their creator. Existing resources retain legacy behavior until their owner explicitly activates enforcement; this avoids changing access silently during the SQLite upgrade. Root bypasses resource rules but still follows reviewed production-change requirements. A limited administrator is an ordinary user with delegated operations, not root.

Only the owner manages groups and attaches or changes native credentials. A delegated resource administrator can manage permitted operations within an explicit grantable ceiling. They cannot expand their own rights, remove existing denies, change enforcement mode or assign execution credentials. Native profile, context, command, credential and environment edits are owner-only; cosmetic configuration can be delegated.

## Review changes and exceptions

In **Settings → Groups & access**, add or remove a member to preview gained and lost operations and surviving denies. Each affected enforced resource has separate parent, named child and remaining child results. Before deleting a group, expand each member’s results to check whether lifting a deny would expose a resource. If another administrator changes access, open a fresh preview before applying. **Review access** shows one team’s rules and exports a local JSON file without names, identifiers, notes or credentials. When no policy references the team, the review suggests another group with identical membership if one exists. This comparison does not change membership.

Use **Review approvals and direct integrations** for the oldest 100 pending database changes by environment and owner. An approval needs an independent person who can approve all its targets. A marked change freeze indicates that the selected executor matches an explicit execution deny. The queue also lists saved direct MCP integrations to migrate. Reconnect clients after enabling the gateway.

In a resource’s **Access** editor, choose **Effective access** and a second person to compare saved permissions. Open a denied operation’s request draft to copy it for review. Nothing is sent automatically. Use **Rules** to inspect all-child rules, differences from copied presets and any missing credential references. Earlier copies may have no recorded preset. Native verification shows how many requested databases have matching observed privileges. An absent result means Otto has no proof for that operation.

Root can set an expiration on an Allow without delegation or access management. Enter a local time. The daemon stores a UTC instant and stops applying the grant on subsequent governed decisions. Other grants remain in force. Review dates and exception notes are informational. Mark a reviewed-execution deny as a change freeze to flag matching requests. The deny remains active until someone explicitly edits it. Before downgrading to a release without expiration support, remove timed grants because an older daemon can ignore the expiration metadata.

A saved schedule and a pending approval do not extend an Allow. The next scheduled database step checks its acting user when it runs. A registered MCP call checks again before sending, even on an open gateway session. Otto cannot recall commands already sent, detached shells, native database clients or direct MCP processes outside its gateway. Stop those processes separately when maintenance ends.

If a registered MCP alias changes after a preview, compare the current and previous server IDs and routing revisions before repeating the call. A changed destination invalidates an earlier approval. Review the replacement card in **MCP → Approvals**. A server administrator can inspect the registration when the destination is unfamiliar. Cards omit hosts, command lines and credentials.

On a visible connection or MCP server without management rights, choose **My access** to inspect your own permissions. Select an optional child scope, check access, then choose a denied operation to draft a request. You can edit and copy the text. Otto sends nothing.

When reviewing a submission grant, check the named database warnings for people who cannot obtain independent approval. The approval list checks each existing request against every target, including both author identities. **Show more approvals** loads the next 100. The same report shows the latest enforcement revision and time for each migrated MCP registration. Reconnect clients launched earlier through Otto. External restarts cannot be confirmed from policy history.

For MCP, review recent calls against the proposed resource policy. This uses current group memberships and up to 200 recorded outbound calls in 30 days. The suggested exact tool list covers observed successful calls that the candidate still permits. Consider occasional work before narrowing access.

## Resource scopes and operations

| Resource | Exact child scope | Independently controlled operations |
|---|---|---|
| Database connection | Database/schema name | Browse, query, export, data changes, schema changes, submit/approve/execute reviewed changes |
| SSH connection | Connection itself | Shell, SFTP read, SFTP write |
| MCP server | Tool name | Discover, invoke, approve, configure |
| AWS account | `bucket:bucket-name` for S3 | Bucket listing, object read/write/delete, bucket administration; EC2, SQS, Athena, EKS, RDS and metrics operations at account scope |
| Kubernetes cluster | `namespace:namespace-name` | Workloads, other resources, secrets, logs, metrics, exec, apply, scale, restart and delete |

For example, give the administrators group discovery and workloads access on clusters X and Y, and the operators group the same rights only on Y. Grant logs on Y separately. An individual deny for `exec` prevents that user executing even if another group allows it. A metrics-only user needs discovery plus metrics, not deployment access.

Namespace-restricted callers cannot request all namespaces or cluster-scoped resources. Secrets have their own operation. k9s exposes a broad interactive client, so it requires unrestricted cluster scope and the full relevant operation set; use the separate namespace-scoped views for limited users. S3 bucket-scoped rules do not grant access to other AWS services.

Lists, direct URLs, HTTP calls and Otto's outward MCP self-calls enforce the same resource checks. Hidden resources return 404. Non-configurers receive redacted connection/credential metadata. Attached resource terminals and protected streams recheck access; cached UI results clear when the effective permissions or signed-in identity changes.

## Database credentials and reviewed changes

For nonroot governed MySQL/PostgreSQL execution, provision a restricted native database credential and select its connection profile in the access rule. Otto checks the actual native privilege ceiling; an application rule cannot make an overly privileged database account safe. Ambiguous native roles, global/delegation privileges, routines and other authority that cannot be proven are refused with `native_scope_required`. The owner must fix the profile rather than broaden application rules just to dismiss the error. Engines without native scope verification reject restricted execution instead of falling back to a privileged shared account. The connection owner running as that connection's own account is ordinary privileged execution and is not sent through the native ceiling, at runtime, when an enforced policy is activated, and when an approved change is preflighted. A rule that selects a different credential profile still is, including when the caller is the owner. A non-owner whose rule names no profile still uses the shared account and still fails closed. Activation still requires root. An approved change still requires `change_execute`, one explicit database target, and a connection that is not read-only.

Governed direct SQL uses a deliberately restricted syntax. Root, and the owner running as the connection's own account, aren't held to it: a form it can't prove (`SHOW FULL PROCESSLIST`, `KILL`, an unlisted cast) is classified by the engine's lexer instead (an unknown statement counts as a write), so the read-only and production checks still apply. Read execution uses native read-only transactions, including owner reads, to prevent functions, operators or views from hiding writes. Production data/schema changes require the reviewed change workflow; `confirm_write` does not bypass it. Read-only connections cannot execute changes.

In Database Explorer → ⋯ → Database changes:

1. Create a draft with a title, SQL script and target connection/database.
2. Select an eligible executor and validate. Validation checks syntax, targets, permissions and credentials without running the script.
3. Submit the immutable artifact for review. A different person approves or rejects it. Impersonation cannot turn self-approval into independent approval.
4. The selected executor executes the approved hash. Script, targets, credentials, policy and approval are checked again before dispatch. Changed inputs require validation and approval again.
5. Inspect per-target attempts and the audit history. Cancellation requests stop further dispatch. An uncertain attempt retains a target lock and requires explicit reconciliation; Otto never retries an uncertain migration automatically.

Reviewed execution currently supports MySQL and PostgreSQL. It is not an automatic rollback engine: DDL may commit before a later statement fails. A failed later statement is recorded as an unknown outcome with completed-statement progress, not success. Restart recovery likewise marks interrupted execution unknown and preserves locks. A reconciled partial outcome releases the lock; inspect it and prepare a separate compensating change when needed.

### Check a revision before execution

Include `-- expect rows 1..10` on its own line above a statement. Open **Statement impact** to see that advisory range, index and implicit commit warnings, related changes across the authorized active queue and disk estimates from your table and free-space measurements. Paste view definitions to find direct and downstream dependencies. View matching covers simple unquoted FROM and JOIN names. Verify complex queries against the catalog.

**Rehearse on a synthetic copy** accepts an array of tables such as the following.

```json
[{"name":"orders","columns":["id","active"],"primary_key":"id","not_null":["active"],"rows":[[1,0],[2,0]]}]
```

Use synthetic values only. A disposable in-memory SQLite database runs simple updates, deletes, column additions and index builds. It commits each successful statement, verifies the resulting effect where possible and stops on the first failure. To simulate conflicts, set `primary_key` to one column name and list columns in `unique` or `not_null`. Review history retains per-statement outcomes without fixture values. Counts and observed lock times describe only the fixture. The estimated log payload uses the average fixture row size for before and after images.

For a simple single-table UPDATE or DELETE with a literal assignment and optional literal comparisons joined by AND, validation also runs bounded read-only probes with the author's access. Other reviewers can see the matching count. A changed count or column signature before execution invalidates approval. This check reflects the author's visibility at that instant. Concurrent changes after a probe are possible. Complex statements and batches require manual verification.

Reviewers can select a range in the saved SQL and attach a question. The originating reviewer can resolve it after comparing the revised SQL to a rejection. After approval, the approving identity can record an execution start window using both operators' availability. No execution is scheduled. When a rollout finishes or is reconciled and all targets are free, Otto sends a private notice to the author, including when the change view is closed.

### Reconcile an interrupted rollout

Inspect each target separately. **Inspect added columns** checks simple column additions on the original target with your read-only query permission. A column may predate the migration. Confirm only effects supported by independent evidence. Use **Draft compensation** to create a separate draft with commented suggestions in reverse order. Review backups and dependencies before editing the draft. Resolve the original attempt separately before executing another change on its target.

Once the outcome is known, an independent operator can attest read-only evidence. Only evidence recorded after reconciliation clears the verification warning. Add aftercare checks with a due date, record observed results when the checks finish, and review outstanding risks before closing.

## Legacy MCP activation

Enforced MCP servers run through the governed gateway and are excluded from direct agent configuration. Enable Otto MCP for the workspace and discover the registered server’s tools in the MCP control plane before invoking them from an agent. Stop active workspace sessions before switching a legacy direct server to enforcement. Otto retires its tracked direct launcher entries while preserving unrelated configuration. Untracked direct entries must be removed explicitly before activation. Previously exported credentials or clients outside Otto must be retired or rotated at their source; changing an Otto policy cannot revoke an external copy of a secret.

## Boundaries and troubleshooting

DB Assistant launches a host coding agent and therefore also requires Agents Edit. Its query helper still enforces connection/database permissions; reading a database alone does not grant access to run an agent. Assist sessions cannot be resumed by a different user or switched to a different child scope.

Revocation prevents subsequent mediated actions and closes denied attached terminals; it cannot undo an already completed action or guarantee immediate termination of an unattached native process.

These controls govern mediated Otto operations. AWS IAM, Kubernetes RBAC and database privileges remain additional native restrictions. They do not isolate an unrestricted host shell or an independently authorized coding agent from the daemon host's ambient credentials.

- Missing resource: check the feature grant, workspace membership and discovery rule for the exact child.
- Visible resource but unavailable action: inspect effective operations and applicable denies.
- `native_scope_required`: provision or select an appropriately restricted native profile; do not use owner credentials for limited users.
- Stale preview/approval: reload, validate and preview the current policy or change again.
- Unknown migration outcome: inspect the target database, then reconcile the recorded attempt. Do not submit the same script as a new change to evade the lock.

The authoritative HTTP shapes are in [API contracts](../contracts/api.md), in the resource-access and database-change sections. Persistence upgrades are append-only migrations 0119 and 0120.
