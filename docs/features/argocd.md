# Argo CD

Otto talks to Argo CD servers over their REST API: it lists applications,
shows one application's resource tree, sync history, events, live-versus-desired
diff, manifests, pod logs and Argo Rollouts, and runs the everyday actions
(sync, refresh, rollback, stop, restart, Rollout promote / abort / retry /
pause / resume). Agents read through `otto.argocd_*` tools and act only with a
person's approval or an auto-approve rule.

Code: `crates/otto-argocd` (client, connections, mappers, routes), the
outward tools in `crates/otto-mcp/src/outward/argocd.rs`. API: `docs/contracts/api.md`
"Argo CD" (types in `ui/src/lib/api/types/argocd.ts`).

## Setup

1. In Argo CD, give a **local account** the `apiKey` capability
   (`accounts.otto: apiKey` in `argocd-cm`) and RBAC for what Otto should do
   (`applications, get` for reads; `sync`, `action/*` for actions).
2. Generate a long-lived token: `argocd account generate-token --account otto`.
   SSO sessions are not supported: the token must be an API key.
3. Add the connection (CI Admin in Otto): name, server URL
   (`https://argocd.example.com`), the token and the environment tag
   (`dev` / `staging` / `prod`). **Test** shows the server version, the
   account the token belongs to and whether it may sync.

The token is kept in the macOS Keychain (`argocd-<id>`) and never returned.
Changing the URL to another origin needs the token again.

## What you can see

- **Applications** — sync and health status, revision, source, images,
  destination, auto-sync, the running operation. Filter by project or name.
- **One application** — sync history (newest first), conditions, managed
  resources, the last operation and its per-resource results.
- **Tree** — every live resource with its parents and health (ReplicaSets,
  pods, a Rollout's AnalysisRuns).
- **Events** — of the application or one resource, newest first.
- **Diff** — live versus desired per managed resource, modified first.
- **Manifests** — the rendered desired manifests at a revision.
- **Logs** — one pod's last lines (default 500), redacted.
- **Rollouts** — each Argo Rollout's strategy, step, pause / abort state,
  replica counts and the actions Argo CD offers for it.

The page refreshes by polling while it is visible; the Argo CD watch stream is
not used.

## Deployment checks

Open **Resources → Pod versions and analysis** for an on-demand snapshot of up
to 40 pods and AnalysisRuns. Check the revision and sample size before drawing
conclusions. The view counts pods by runtime image digest. A shared tag alone
leaves the build unknown. The Git comparison recognizes images pinned under
`spec.template.spec.containers`. CI can add this example to a workload’s
`metadata.annotations` in Git, using the actual digest, run and full source SHA.

```yaml
otto.dev/artifacts: |
  [{"provider":"jenkins","run":"shop/31","commit":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]
```

For `github-actions`, use `owner/repo/run-id`. For Jenkins, use
`folder/job/build-number` or `job/build-number`. Use **Compare with CI** to
choose a connection and check the checkout SHA and a matching Docker push
in the sampled console logs (up to four GitHub jobs and five hits per log).
A pull, tag or archive digest cannot verify the push. Otto does not independently attest CI signatures.
Rollout analysis shows the latest linked measurements. Missing values and
unsupported nonnumeric samples remain explicit.

When renaming an application, put the comma-separated old names in the
Application annotation `otto.dev/previous-names`. Jenkins environment presets
then point out the unique declared replacement without changing the link.

**Diff** groups manifests by the `otto.dev/template` or
`config.kubernetes.io/origin` annotation. The optional generated-field filter
ignores status and five metadata fields (uid, generation, managedFields,
resourceVersion and creationTimestamp). Live changes can come from people
or controllers. Treat listed paths as potential overwrites.

**Sync** shows candidates for pruning, and lets you choose specific resources.
The next window estimate supports weekly schedules in UTC or an IANA time zone with minute resolution.
Argo CD makes the final decision. After submission the console waits for a
new successful operation, matching revision, reconciliation and health while
the application is open. Use **History → Copy redacted chronology** to copy
only timestamps, entry numbers, short commit hashes and initiation modes.

Before a rollback, the UI compares the two deployments' rendered manifests.
A producer can declare `otto.dev/schema: orders` and `otto.dev/generation: "3"`.
Use **Related applications** to include up to four synced clients or producers
on the same connection. A deployment can carry an issue reference such as
`otto.dev/promotion: REL-128` to identify the promotion decision in the review.
An older client can declare `otto.dev/requires: '{"orders":[1,2]}'` for the
inclusive supported range. The review flags this mismatch. Check the actual
schema and dependencies, then enter the ordered recovery steps. These notes
are local to the confirmation and do not run automatically. The review applies
to the desktop rollback flow. Other API clients retain their existing controls.

## Actions

| Action | What Argo CD does | Confirmation |
|---|---|---|
| Sync (revision, prune, dry run) | `POST …/sync` | the application's name |
| Refresh / Hard refresh | `GET …?refresh=normal\|hard` | none (nothing changes in the cluster) |
| Rollback (history entry) | `POST …/rollback` (refused while auto-sync is on) | the name |
| Stop sync | `DELETE …/operation` | the name |
| Restart / Promote / Promote full / Abort / Retry / Pause / Resume | resource action (`…/resource/actions/v2`, v1 fallback) | the name |

*Promote* is Argo CD's `resume` action — the same as
`kubectl argo rollouts promote` (it clears the pause). Actions need CI Edit
and are audited (`argocd.sync`, `argocd.rollback`, …) with every option sent.
An agent session's own credential is refused on every action route.

## Agents

| Tool | Kind |
|---|---|
| `otto.argocd_list_apps { connection_id?, project?, q? }` | read, default-on, no approval |
| `otto.argocd_get_app { connection_id, app, part? }` (`summary`, `tree`, `events`, `diff`, `rollouts`) | read, default-on, no approval |
| `otto.argocd_action { connection_id, app, action, … }` | approval-gated, irreversible tier |

`connection_id` takes the connection's id or name. Each `argocd_action` call
files an approval card that names the connection (with a **PRODUCTION**
marker on a prod connection), the application, the action and every option
(prune is spelled out). Once approved — or covered by an auto-approve rule —
the call runs as the person. This holds for an MCP token with a write grant
too (one minted without a scope has it): the grant that lets such a token
skip the card for other writes does not cover `argocd_action`; it asks
unless a rule covers the call.

**Auto-approve.** MCP → Auto-approve → a per-tool rule for
`argocd_action` with *allow irreversible*. Narrow it with `args_match`
(API) to a connection, an application and/or an action, e.g.
`{"connection_id": "<id>", "app": "shop", "action": "refresh"}`. A rule that
can reach a prod connection is shown as **includes production**.

## Limits

- No SSO login; no application create / delete / edit; no ApplicationSets.
- No watch stream: the page polls.
- At most 20 Rollouts read per application.
- Netguard: public addresses only unless *allow private* is set; plain
  `http` only for loopback; redirects only within the same origin.

## Troubleshooting

| Message | Fix |
|---|---|
| "Argo CD did not accept the API token" (502) | The token expired or the account lost `apiKey`: generate a new one and edit the connection. |
| "The token's account may not do this" (502) | Grant the account the policy in `argocd-rbac-cm` (`p, role:otto, applications, sync, */*, allow`). |
| "Argo CD refused it" (409) on sync | Another operation is running: wait, or **Stop sync** first. |
| "Argo CD refused it" (409) on rollback | Disable auto-sync on the application first. |
| A private address is refused (400) | Edit the connection and enable *allow private* (internal servers). |
