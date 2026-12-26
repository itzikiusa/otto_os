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

A server behind Cloudflare Access also needs a **Sign-in**: choose one in the
connection's form (see [Sign-ins](./sign-ins.md)). It opens the way to the
server; Argo CD itself still uses the token.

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

The page refreshes by polling while it is visible, the open tab included; the
Argo CD watch stream is not used.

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

**Auto-approve.** MCP → Access → Rules → New rule → a per-tool rule for
`argocd_action` with *allow irreversible*. Narrow it with `args_match`
(API) to a connection, an application and/or an action, e.g.
`{"connection_id": "<id>", "app": "shop", "action": "refresh"}`. A rule that
can reach a prod connection is shown as **includes production**.

## Limits

- No SSO login to Argo CD itself; no application create / delete / edit; no ApplicationSets.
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
| "Signed out of …" | The Cloudflare Access session ended: choose **Sign in**. |
| "Choose a sign-in…" | The server is behind Cloudflare Access: edit the connection and pick a [sign-in](./sign-ins.md). |
| A private address is refused (400) | Edit the connection and enable *allow private* (internal servers). |
