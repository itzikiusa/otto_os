# Connections — SSH, Databases, Tunnels & the SFTP Browser

A **Connection** is a saved, reusable profile for reaching a remote endpoint —
an SSH host, a MySQL / PostgreSQL / Redis / MongoDB / ClickHouse server, or any
custom CLI. **Connections** opens the saved library at `#/connections`.
The list groups profiles and Kafka clusters by section. Press **/** to search.
Use **Filter** for kind or section. The environment buttons match the saved
environment, even when the name or host mentions another environment.
Choose **⋯ → Compact view** to fit
more rows on this device. **⋯ → Customize view** lets you pin toolbar actions
and set the default filter.

### Distinguishing saved targets

The library always leads with the saved name. Check the destination and
environment before opening. For a database behind an SSH tunnel, **via**
identifies the gateway. When two entries share a name, open sessions and
database tabs can add the destination after the name. Kafka
and CI show the environment or provider. API environments can show the
workspace, AWS accounts the region and Kubernetes clusters the context.
When those labels also match, Otto adds part of the saved identifier.
Renaming the entry keeps its identity.

Paste a Kafka bootstrap address including its exact port to see the matching
broker on the cluster row. Use brackets around an IPv6 address with a port.
When several environments share an SSH gateway, searching for that gateway
shows each final destination and its access mode. Press Enter to review a
match before choosing **Open**. The row menu offers **Copy details with
environment**. Details can suggest matching profiles in the same scope.
Selecting one opens its details without connecting.

If your last CI connection or Kafka cluster disappears, choose a replacement
in the switcher or cluster list. When the active database profile is missing
after a restart, the other saved tabs stay disconnected until you pick one.
On a narrow screen, use **Choose connection** to see those tabs.

### Opening a connection

Click or tap a row once to open it. Choose the info button or **⋯ → Show details**
to inspect the target, environment and last check without starting a connection.
Select a column heading to sort within sections. On smaller screens, use
**Filter → Sort by**. **Pinned** and **Recent** keep the folder path visible.
Choose **Show in folder** in Details to reveal the original profile in the library.

A database opens in the workbench. SSH and custom profiles start a terminal,
and Kafka clusters open the broker view.

Press **/** or type in **Search connections** and use ↑ or ↓ to highlight a match.
Direct matches take priority. Otto tries fuzzy matches if none match directly.
Choose **Details** or press **Option+Enter** on the highlighted search result
to inspect it without starting a session. Closing the sheet keeps the match selected.
Check the target under the search field before pressing Enter to open it.
Esc clears the text. Returning with Back can restore the highlighted preview
without changing the workbench target. If you switched workbench tabs, the
newly active tab takes priority when you return.

On desktop, hover over a database tab to see the engine and host. The **×**
beside the tab name closes that connection. Closing the last tab returns to
the library. Choose **All connections** to return without closing any tabs.
Choose **Open** beside the session count in the library or desktop workbench.
Search by name, engine or host, or type **draft** to find unfinished queries.
The list shows the active target as **Current** and marks query drafts with **Draft**.
Click a session or use ↑ or ↓ and Enter to resume it. Use its **⋯** menu for actions on that tab,
or **Manage** for actions across sessions.

Opening an authorized SSH/custom profile drops you into a **live terminal session**
sitting side-by-side with your agents (same session machinery), driven by the system client binary
(`ssh`, `mysql`, `redis-cli`, `mongosh`, `clickhouse-client`, …). The very same
Connection objects feed the **Database Explorer** (native data access — see
[`./database-explorer.md`](./database-explorer.md)) and the **Kafka viewer** (see
[`./message-brokers.md`](./message-brokers.md)); a connection's SSH-tunnel block is
the shared bridge those features use to reach private databases and brokers.

For **SSH** connections only, Otto also exposes an **SFTP file browser** — list,
open, download, upload, mkdir, rename, and delete remote files over the exact same
SSH auth through the system `sftp` and `ssh` clients.

Secrets (passwords, key passphrases) **never** live in the SQLite state DB or in
the repo — only in the **macOS Keychain**, referenced by an opaque key. The daemon
listens on `127.0.0.1:7700` (loopback) and runs on *your* Mac, so SFTP
download/upload read and write *your* real local disk.

---

## 1. Overview & where it lives

| Concern | Location |
|---|---|
| Saved connections and open sessions | `ui/src/modules/connections/ConnectionsPage.svelte`, `ui/src/lib/database/SessionSwitcher.svelte` |
| Workbench | `ui/src/modules/database/DatabasePage.svelte` |
| Create / edit form (all kinds) | `ui/src/modules/connections/ConnectionForm.svelte` |
| SFTP browser UI | `ui/src/modules/connections/SftpBrowser.svelte` |
| SFTP client store (per-connection cwd) | `ui/src/lib/stores/sftp.svelte.ts` |
| Profile CRUD + open/test service | `crates/otto-connections/src/service.rs` |
| Per-kind command builders | `crates/otto-connections/src/builders.rs` |
| REST router (connections + SFTP + sections) | `crates/otto-connections/src/http.rs` |
| Shared SSH-tunnel helper (`-L` / `-D`) | `crates/otto-ssh/src/lib.rs` |
| SFTP-over-`sftp` engine | `crates/otto-ssh/src/sftp.rs` |
| Domain types (`Connection`, `ConnectionKind`, `Environment`, `ConnectionSection`) | `crates/otto-core/src/domain.rs` |
| Request/response shapes (`UpsertConnectionReq`, `Sftp*`) | `crates/otto-core/src/api.rs` |
| Authoritative contract | `docs/contracts/api.md` (§ Connections #25–30, § SFTP, § sections, § MCP) |

> **One hub, governed actions.** `#/connections` shows all profile kinds and
> Kafka clusters in one tree. DB profiles open the workbench; SSH/custom profiles
> open a terminal only when the current identity has `shell` authority. Governed
> database/custom profiles cannot bypass native restrictions through terminal
> clients. Root provisions identities and passwords, then delegates individual
> operations through the connection's **Access** menu.

---

## 2. Defining a connection

As the owner, choose **New connection**. On the empty page this opens the
setup dialog directly. In the header menu, choose **Database…**, **SSH host…**
or **Custom CLI…**. For a database, pick a kind or use **Paste a connection URI**
and **Continue**. Enter a name and choose the environment. Expand **More options**
for the section, read-only setting and database SSH tunnel.

Use **Test** to check unsaved database or SSH settings. **Create connection**
opens a new database in the workbench. SSH and custom profiles stay in the list
until you open them.

A profile is one `UpsertConnectionReq`:

```jsonc
{
  "name": "staging mysql",          // required, display name
  "kind": "mysql",                  // ssh | mysql | postgres | redis | mongodb | clickhouse | custom
  "params": { /* per-kind, below */ },
  "secret": "s3cr3t",               // write-only → Keychain; omit on PATCH to keep
  "first_command": "USE app_db; SHOW TABLES;",  // optional; typed into the PTY after connect
  "section_id": null,               // sidebar grouping; null = ungrouped
  "environment": "dev",             // dev | staging | prod  (write-gate, DB Explorer)
  "read_only": false                // hard write-lock regardless of environment
}
```

- **`kind` is immutable.** A PATCH that changes `kind` is rejected (`400 invalid`,
  *"connection kind cannot be changed — create a new connection"*). Pick the right
  kind up front.
- **`environment` / `read_only` use true PATCH semantics.** On *create*, absent ⇒
  `dev` / `false`. On *PATCH*, absent ⇒ **keep the stored value** — a partial PATCH
  can never silently downgrade a `prod` or read-only profile and disable its
  write-guard. `prod` and `read_only` are danger flags consumed by the DB Explorer
  (writes/DDL require an explicit confirm); they don't restrict terminal sessions.
- The returned `Connection` **never** contains the secret — only `secret_ref`
  (a Keychain item name like `conn-<id>`) is stored, and even that is internal.

### Per-kind `params`

`params` is a free-form JSON object; the builder reads only the keys it needs.
**Missing required params don't fail** — the profile falls back to a plain login
shell (`$SHELL -l`) so a `first_command` can still run. Validation happens at
create/update via `validate_params`, which simply tries to build the command.

| Kind | Required | Optional `params` | Client binary | Secret channel |
|---|---|---|---|---|
| `ssh` | `host` | `port`, `user`, `identity_file`, `jump` (`ProxyJump`) | `ssh` | ssh-agent / key — no password in argv |
| `mysql` | `host` | `port`, `user`, `db`, `jump`, `identity_file` | `mysql` | `MYSQL_PWD` env |
| `postgres` | `host` | `port`, `user`, `db`, `jump`, `identity_file` | `psql` | `PGPASSWORD` env |
| `redis` | `host` | `port`, `db` (→ `-n`), `jump`, `identity_file` | `redis-cli` | `REDISCLI_AUTH` env |
| `mongodb` | `conn_string` | (`{secret}` placeholder inside the URI) | `mongosh` | substituted into the URI |
| `clickhouse` | `host` | `port`, `user`, `db`, `jump`, `identity_file` | `clickhouse-client` | `CLICKHOUSE_PASSWORD` env |
| `custom` | `command_template` | any `{placeholder}` keys + `{secret}` | parsed from template | `{secret}` substitution |

Notes:
- **SSH:** built as `ssh [-i identity] [-p port] [-J jump] user@host`. With no
  `host`, you get a login shell. With an identity and a single-hop jump, the
  hop is reached through `-o ProxyCommand=ssh -i <identity> -o
  IdentitiesOnly=yes … -W %h:%p <jump>` instead of `-J`, so the hop
  authenticates with that key too (`-J` would let it pick its own from
  `~/.ssh/config` or the agent). The tunnels and SFTP do the same; a
  multi-hop chain keeps `-J`.
- **MongoDB:** you supply the whole connection string as `conn_string`. If it
  contains the literal token `{secret}`, the stored secret is substituted in
  (`mongodb://app:{secret}@host/db`); a `{secret}` reference with no stored secret
  is a real `400`. Atlas `mongodb+srv://…` URIs are fully supported.
- **Password on the command line (`warn_argv`).** **MongoDB** puts the
  password in argv, where other users of the same machine can see it in the
  process list, when its `conn_string` carries one — inline (`user:pw@`) or as
  `{secret}` — because `mongosh` takes the whole URI as an argument.
- **Jump host (`jump`).** The client runs on the jump host, where env vars do
  not travel and argv is visible to every user: MySQL gets `-p`, ClickHouse
  `--ask-password`, and MongoDB its URI without the password, so each client
  prompts in the terminal instead. The builder returns
  `warn_argv = true` and the connection form shows a warning: from the Test's
  `warn_argv` when the probe reported one, otherwise from the same rule applied
  to the form's values. The Database Explorer's native drivers are not affected.
  Prefer key/agent paths where possible.
- **Custom:** the `command_template` is rendered by substituting every other
  `params` key as `{key}`, plus `{secret}` from the Keychain, then split with
  shell-words quoting. Example: `psql -h {host} -U {user} {db}` with
  `host`/`user`/`db` params, or
  `kubectl exec -it pod -- sh -c 'tail -f /var/log/app.log'`.

### Authentication: password vs. key

- **Password / secret** → stored in the macOS Keychain (`secret`, write-only).
  Injected per kind via env (`MYSQL_PWD`, `REDISCLI_AUTH`), URI substitution
  (Mongo), or argv (ClickHouse, and MongoDB when its URI carries the password —
  see `warn_argv` above). On *PATCH*, omit `secret` to keep the
  existing one; provide it to replace.
- **SSH key / agent** → set `identity_file` (a path to a private key on disk; a
  "Browse…" picker is in the form) or rely on your ssh-agent and `~/.ssh/config`.
  Otto shells out to the system `ssh`/`sftp`, so it honours **ssh-agent,
  `~/.ssh/config`, and `known_hosts`** automatically — there is no password
  prompt channel for SSH. The form hint reads *"Identity OR password — both
  optional."*
- Deleting a profile (`DELETE`) also deletes its Keychain item.

### Engine-only params (DB Explorer / native drivers)

The form persists two extra `params` blocks for the **DB-engine kinds** that are
consumed by the native Database Explorer / Kafka drivers, **not** by the terminal
builders above:

- **`params.tls`** — `{ mode: disabled|preferred|required, verify, ca_cert,
  client_cert, client_key, server_name }` for TLS/SSL to the database.
- **`params.ssh`** — a structured SSH-tunnel config `{ host, port?, user?,
  identity_file? }` (an `otto_ssh::SshTunnelConfig`) used by the warm-tunnel pool.

These are distinct from the flat `jump` / `identity_file` keys, which the
*terminal* builder uses to wrap a DB CLI through a bastion (see §5). The DB
Explorer doc covers `tls` / `params.ssh` in full.

---

## 3. Connection sessions (terminal)

`POST /connections/{id}/open` builds the per-kind command, spawns it as a PTY
session in a workspace, and stamps `last_opened_at` for recency ordering. The
session lives in the normal session manager (split panes, attach, restart) — see
the sessions docs.

- **Body:** `{ "title": null, "workspace_id": null }` (both optional). `title`
  defaults to the connection name. `workspace_id` is **required only for global
  connections** (which have no workspace of their own); a 400 is returned if it's
  missing for one.
- **`first_command`** is written into the PTY ~1.5s after spawn, followed by a
  newline — handy for `USE db; SHOW TABLES;` or `cd /var/log`.
- **SSH shell:** an interactive login on the remote host over the PTY — a real
  terminal, scrollback, resize, copy/paste, the lot. The ssh (and a DB CLI's
  jump-host wrapper) runs with `ServerAliveInterval=15` / `ServerAliveCountMax=2`,
  so a dead link ends the session in ~45 s instead of leaving a hung PTY; each
  option is left out when your `~/.ssh/config` sets it.
- **DB CLIs:** `mysql` / `redis-cli` / `mongosh` / `clickhouse-client` open
  interactively against the target; you type SQL/commands directly.
- The Connections page also offers **"Open beside"** — the new terminal lands in a
  split pane next to the current session instead of replacing the active tab.

### Test connection

`POST /connections/{id}/test` runs a **headless** probe (10s timeout) and returns
`TestConnectionResp { ok, latency_ms, message, warn_argv, warn_key_perms?, hint?, detail? }`
— `detail` is the failed client's full stderr (last 8 KB, secrets and PEM blocks
redacted), on the CLI-probe path only (SSH, Custom; absent on success and on the
driver-backed DB path):

| Kind | Probe |
|---|---|
| `ssh` | `ssh -o BatchMode=yes -o ConnectTimeout=5 … <target> exit` |
| `mysql` / `clickhouse` | client + `SELECT 1;` on stdin |
| `redis` | client + `PING` on stdin |
| `mongodb` | `mongosh --quiet --eval "db.runCommand({ping:1})"` |
| `custom` | runs the command as-is |

On failure the line that **explains** the failure is surfaced. For anything run
through `ssh` (the SSH kind, or a DB client on a jump host) that is chosen by
`otto_ssh::diagnose`: ssh's notices — *"Warning: Permanently added … to the list
of known hosts"*, OpenSSH 10's three-line post-quantum `** WARNING`, *"Pseudo-terminal
will not be allocated"* — are skipped, a known failure pattern wins, else ssh's
last line (its fatal error). Recognised failures also get a **`hint`** saying what
to change (auth rejected → user / identity file / `ssh-add`; host key changed →
`ssh-keygen -R <host>`; DNS → VPN/DNS; refused → port/sshd; timed out →
VPN/firewall/jump host; key too open → `chmod 600`). A profile with **no host**
(or no conn string / template) reports `ok:false` *"nothing to test"* instead of
probing its local-shell fallback. Other kinds surface the first stderr line.
Either way credentials are **redacted** first: `scheme://user:pass@host` userinfo is stripped and
`--password <x>` / `-p <x>` / `--password=<x>` argv is replaced with
`<redacted>`. For DB-kind connections, when the server has wired a `DbTester`
(the Database Explorer's warm-tunnel pool), the probe is routed through the native
driver path and **reuses a cached `ssh -L` forward** instead of spawning a fresh
`ssh -J` child — a second test on an already-open connection skips the SSH
handshake entirely. SSH and Custom always use the CLI subprocess path.

**Test before saving.** The New/Edit connection sheet's **Test** button probes
the form's *unsaved* values: DB kinds through `POST /connections/unsaved/db/test`
(driver path), SSH through `POST /connections/unsaved/test` (the same `ssh …
exit` probe; root only, nothing persisted, no Keychain read). A failure opens a
panel at the end of the form with the full message, the hint and any key
permission warning. Editing any field clears
a stale result.

### Interpreting and repeating checks

After 30 minutes an old failure becomes a dated note. Open **Details** for the
complete last diagnostic and choose **Test again** to run a new check. Opening
the library does not test connections. An active session takes precedence over
an older result.

In the database form, **Test** checks Database Explorer. **Test terminal route**
uses the local database driver and, for a jump host, a temporary forward with
the terminal's SSH settings. It reads the jump port from OpenSSH settings and
does not launch a remote client. The two routes are independent. When replacing
a saved database password, test the new value successfully before saving.
Changing the tested settings requires another test.

The owner can expand **Check SSH identity and access** in Details. Select
**DNS**, **Transport**, **Host identity** or the complete authentication check.
Direct DNS checks resolve locally. For an SSH proxy, Otto indicates where
resolution happens and leaves private names to that proxy. Transport and
identity checks use an SSH handshake without offering destination credentials.
Jump hosts can still require authentication. The full check signs in and runs
`exit`. Effective hop names come from OpenSSH configuration. Custom proxy
commands stay hidden. Compare the observed fingerprint with the default
`known_hosts` file and verify a mismatch independently before rotating a key.

### Reviewing and recovering routes

Before saving a changed route, review active terminals, open SQL tabs, copied
profiles and linked requests across visible workspaces. Close a directly affected
database first and reopen it after saving. **Close when idle** in its row menu
waits for queries in this workbench, including background tabs. Existing
terminals stay on their original endpoint until reconnected. Database and
Kafka settings copied from an SSH profile stay independent. Linked API
requests can use the changed route on their next send after you approve it.

To recover from a disconnect, open an SSH profile's **⋯ → Recheck routes…**.
Review the matching routes before choosing **Test routes**. Otto opens or
reuses the API tunnel for linked requests, then checks compatible database and
Kafka routes in order. Each route shows its own result. No saved requests,
queries or messages are replayed. Closing the dialog stops subsequent checks.

For session network profiles, leave the local port blank for a temporary
loopback port. Owners may request a fixed port from 1024 through 65535.
**Check local port** can show the listening process and PID. The check does
not reserve the port. A conflict at launch stops the forward. The session's
network details show when the group of forwards opened and when it stopped.

### Pinning & recency

Use **Pin** in the details pane or **⋯ → Pin connection** on a row.
The profile stays in its section and also appears in **Pinned**. **Recent**
sorts by last use by default. Returning from the workbench preserves your
position. Reopening **Recent** refreshes the list and keeps your chosen sort.

A saved profile pin is shared with everyone who sees that connection. It uses
`PATCH /connections/{id}/pin` with `{pinned: bool}` and requires edit access.
Kafka pins are stored on this device for the current user and workspace.
Opening a connection records `last_opened_at`. Previewing a target leaves that
time unchanged.

---

## 4. SSH tunnels (`crates/otto-ssh`)

Otto has **no embedded SSH stack** — every tunnel shells out to the system `ssh`,
so it inherits ssh-agent, `~/.ssh/config`, and `known_hosts`. There are two
forwarding modes, sharing the same liveness/teardown machinery. Both add these
baseline `ssh` options: `-N` (no remote command), `BatchMode=yes`
(non-interactive auth), `ExitOnForwardFailure=yes` (fail fast if the local port
can't bind), `ConnectTimeout=10`, and `ServerAliveInterval=15` (keep-alive). The
tunnel `ssh` child is **killed on drop**, and `open*()` waits up to **12s** for the
local port to accept a TCP connection before returning (or surfaces ssh's stderr —
diagnosed as above, with the fix hint appended, also when the 12s deadline hits).
An IPv6-literal remote host is bracketed in the `-L` spec (`[fd00::5]:5432`).

### Local forward — `ssh -N -L`

```
ssh -N -L 127.0.0.1:<ephemeral>:<remote_host>:<remote_port> user@bastion
```

A fixed local port maps to **one** remote endpoint; the driver connects to the
local end. Used for the **single-endpoint** database engines: **MySQL, Redis,
ClickHouse**. (`SshTunnel::open(cfg, remote_host, remote_port)`.)

### Dynamic SOCKS5 — `ssh -N -D`

```
ssh -N -D 127.0.0.1:<ephemeral> user@bastion
```

A local SOCKS5 proxy through which a SOCKS-aware client **resolves and dials
arbitrary hosts** from the SSH server's network. Used for:

- **MongoDB (Atlas / replica sets).** A `mongodb+srv://` URI triggers an SRV DNS
  lookup that returns **multiple** member hostnames the driver must each reach,
  and the per-host SNI/TLS handshake must match those private names — a single
  `-L` forward (one fixed `local:remote` pair) **cannot** represent that topology.
  SOCKS5 lets the driver resolve + connect to every member through the proxy as if
  it were inside the VPC, with SNI preserved. **This is why Mongo/Atlas needs `-D`,
  not `-L`.**
- **Kafka brokers (MSK).** MSK advertises per-broker private DNS names that a
  single local forward likewise can't represent; the Kafka viewer uses the SOCKS
  proxy (with metadata/coordinator rewriting — see the brokers doc).

(`SshTunnel::open_socks(cfg)`.)

### Bastion / jump-host config

A tunnel config is `SshTunnelConfig { host, port (default 22), user,
identity_file? }`. In the **DB-engine form** this is the *"SSH tunnel (reach the
DB through a bastion)"* section: **Tunnel host**, **Port**, **Tunnel user**,
**Identity file** (with a Browse… picker). It is stored as `params.ssh` and used
by the Database Explorer / Kafka driver paths.

For a **terminal** DB session, the flat `jump` param instead wraps the CLI:

```
ssh -t [-i identity] <jump> -- mysql -h db.internal -P 3306 -u root mydb
```

i.e. the DB client runs *on the bastion* (`maybe_wrap_ssh_tunnel` in
`builders.rs`). ssh hands the remote command to the bastion's shell as one
string, so every word is **shell-quoted** (a database name or user with a space,
`;` or `$` can't split or inject). ssh never forwards the local environment, so a
saved password can't reach the remote client without landing in an argv: MySQL
gets `-p` and **prompts on the terminal**, psql prompts when the server asks, and
for Redis run `AUTH` in `redis-cli`. The **SSH tunnel** section (`params.ssh`) is the
path that signs in automatically: the Database Explorer drives the driver
through an `ssh -L`/`-D` forward. MongoDB and Custom terminals ignore `jump`, so
the form only offers *Connect via SSH* for MySQL / PostgreSQL / Redis /
ClickHouse.

### `AllowTcpForwarding` gotcha

`-L` and `-D` forwarding only works if the bastion's `sshd` permits it. If
`/etc/ssh/sshd_config` sets `AllowTcpForwarding no` (the common hardened default
on locked-down jump hosts), the forward is refused and — because Otto passes
`ExitOnForwardFailure=yes` — `ssh` exits immediately. You'll see *"ssh tunnel
exited early"* / *"administratively prohibited: open failed"*. Fix it on the
bastion: `AllowTcpForwarding yes` (or `local`/`all`), then reload `sshd`.

---

## 5. SFTP file browser (`crates/otto-ssh/src/sftp.rs`)

Browse, read, and transfer files over an **SSH** connection's existing auth.
Otto uses the system **`sftp`** client for directory listings and the
**`ssh`** client's SFTP subsystem for verified transfers and link targets.
Both use the saved host, keys, SSH agent, config and jump hosts. The local
side of every transfer is the **daemon host's real disk**.

- **SSH only.** Every SFTP route requires `kind == ssh`; anything else → `400`
  (*"SFTP is only available for SSH connections"*). The browser button only shows
  on SSH rows.
- **Warm multiplexed connection.** Each browse session owns a private
  `ControlMaster` socket (`ControlPersist=60s`) under a unique temp dir, removed
  on drop — so the many small `sftp` invocations a browse session makes reuse one
  multiplexed connection, fast even through a bastion. Confined agent and shell
  sessions can't `connect()` to it (or to the IDE's `/tmp/oi-*` remote-target
  sockets, or the tunnel pool's `omux-<pid>` masters), so they can't ride the
  logged-in connection.
- **Survives sleep / network changes.** The master sends keep-alives
  (`ServerAliveInterval=15`, `ServerAliveCountMax=2`) so a dead path makes it
  exit within ~30s instead of TCP's ~2h; metadata ops (`pwd`/`ls`/`mkdir`/`rm`/
  `rename`) are bounded at **60s** and whole-file `get`/`put` at **600s**. A
  timed-out op also tears the master down (`ssh -O exit` + socket removal), so
  the next request dials a fresh connection rather than re-attaching to the hung
  one. Failures report the diagnosed stderr line + fix hint (see *Test
  connection*).
- **No option smuggling.** The destination follows `--`, and a profile host /
  user / jump starting with `-` (a legacy or imported row) is refused before
  `sftp` is spawned.

### UI flow

On an SSH profile, choose **⋯ → Browse files (SFTP)**. The first visit
opens the remote home folder.

- Select a folder name or a breadcrumb to navigate. **Go to folder** (⌘L)
  lets you enter a remote path directly.
- Choose **View** to preview up to **1 MiB** of text. Otto shows a notice
  if the file is larger.
- **Download** → pick a local destination directory (on the daemon host) via the
  folder picker; toasts the saved path + byte count.
- **Upload** opens a review before copying one local file into the current folder.
  Check the proposed permissions and SSH account against the existing owner
  and group. To keep the modification time, check **Preserve modification time**.
  Replacing an existing file requires the server's atomic rename extension.
- Choose **⋯ → Bookmark this folder** to save one location for the profile.
  Select **Go to** in that menu to return. Choose **Compare and upload folder**
  to review up to 256 regular files directly inside a local folder. Subfolders
  and links are excluded. Hidden files start unchecked.
- **Skip unchanged** compares size and modification time. Enable **Compare
  SHA-256** to read matching remote files and compare contents. Review the
  selected size against available space when the server reports it.
- Each new transfer defaults to 1 MiB/s when an SSH tab is live. Use **⋯**
  to choose a fixed limit or unlimited speed for subsequent jobs.
- If a transfer disconnects, choose **Resume** within 30 minutes. Otto checks
  the selected profile, source content and partial bytes before continuing.
  Verification requires extra reads. In particular, Otto reads a download's
  source once for SHA-256 before copying it.
- Closing Files leaves active transfers running and discards unsent queue
  entries. A failed transfer stops the queue. Use **Browse files** to inspect
  the result before starting more work.
- Read-only profiles block uploads, folder creation, renames and removals.

### Path handling & guards

- A leading `~` in a **local** path expands to the daemon user's `$HOME`.
- Choose an existing folder for **Download**. Otto uses the remote filename
  and refuses to overwrite an existing destination.
- **Control-character guard (local-RCE defence).** `sftp -b` is line-oriented and
  supports a `!cmd` local-shell escape, so a remote filename containing a newline
  could split the batch and smuggle a `!command` onto its own line. Every path is
  run through `quote_checked`, which **rejects any control character** (newline,
  CR, tab, NUL, …) before quoting — *"path contains a control character (rejected
  for safety)"*. No legitimate path needs one. Ordinary names (spaces, quotes,
  backslashes) are double-quoted/escaped and pass fine.
- Listings are parsed from `ls -la` longname output, tolerating command echoes,
  the `sftp>` prompt, and `total N` headers. Otto resolves symlink targets
  separately with READLINK, keeping literal arrows in names. The lookup
  stops after 128 links or three seconds. Unresolved targets show as unavailable.
- `sftp` client errors (permission denied, no such file) surface as a
  `502 upstream` carrying the first stderr line.

---

## 6. Sidebar sections / grouping

Connections are organised into a **single global tree** of user-defined
`ConnectionSection`s, nestable via `parent_id`. The Connections page and the
Database Explorer **share the same section tree** (the historical `scope` query
param — `connections` / `db` — is accepted for backward compatibility but ignored;
both pages render one tree).

- **Create / rename / delete / reorder / reparent** via the section endpoints
  (§7). Deleting a section removes its sub-sections too; their connections fall
  back to **Ungrouped** (never deleted).
- Use **New connection → New section…** to add a section. Open its **⋯** menu
  for **Add sub-section…**, **Rename…**, **Move into** or **Delete…**.
  **Move into → Top level** takes a nested section out of its parent.
- In a profile or cluster's **⋯** menu, choose **Move to section** and a
  destination. Choose **Ungrouped** to take it out of its current section.
- Root-managed global connections use the same global section tree.
- **Search connections** ranks matching names, hosts, environments, kinds and
  section paths together. **Filter** narrows the list by kind or section.

---

## 7. API / contract reference

`docs/contracts/api.md` is authoritative; all paths are under `/api/v1`. Auth is
the connection's workspace role — or, for **global** (workspace-less) connections,
the caller's `Connections` grant: `Edit` to use one, `Admin` to edit/delete the
shared record. Every connection the UI creates is global, so in practice that
grant is what decides access.

### Connection CRUD (#25–30)

| Method & path | Auth | Request → Response |
|---|---|---|
| `GET /workspaces/{id}/connections` | ws viewer | — → `Connection[]` (incl. globals; secret never present) |
| `POST /workspaces/{id}/connections` | ws editor | `UpsertConnectionReq` → `Connection` (created workspace-independent / global) |
| `PATCH /connections/{id}` | ws editor (global: `Connections:Admin`) | `UpsertConnectionReq` (PATCH semantics) → `Connection` |
| `PATCH /connections/{id}/pin` | ws editor (global: `Connections:Edit`) | `{pinned}` → `Connection` |
| `DELETE /connections/{id}` | ws editor (global: `Connections:Admin`) | — → 204 (deletes Keychain secret) |
| `POST /connections/{id}/open` | ws editor | `{title?, workspace_id?}` → `Session` |
| `POST /connections/{id}/test` | ws editor | — → `TestConnectionResp{ok, latency_ms, message, warn_argv, warn_key_perms?, hint?, detail?}` |

When `connections.owner_private` (a daemon setting) is **on**, non-root users see
and may mutate only connections they created.

### SFTP — `/connections/{id}/sftp/*` (SSH only)

| Method & path | Auth | Request → Response |
|---|---|---|
| `GET …/sftp/list?path=` | ws viewer | — → `SftpListResp{path, entries: SftpEntry[]}` (empty path ⇒ `pwd` then list) |
| `GET …/sftp/read?path=` | ws viewer | — → `SftpReadResp{text, truncated, binary?}` (≤ 1 MiB UTF-8; a non-UTF-8 file → `binary: true`, empty `text`) |
| `POST …/sftp/download` | ws editor + root (writes a daemon-host path; non-root → 403 `HOST_PATH_ROOT_ONLY`) | `{remote_path, local_path}` → `SftpDownloadResp{local_path, bytes}` |
| `POST …/sftp/upload` | ws editor + root (reads a daemon-host path; non-root → 403 `HOST_PATH_ROOT_ONLY`) | `{local_path, remote_path}` → 200 |
| `POST …/sftp/preview` | ws editor + root, SFTP read | Preview file metadata, space, optional SHA-256 and atomic replacement capability |
| `POST …/sftp/transfers` | ws editor + root, SFTP read and upload write permission | Start or resume a verified transfer → `SftpTransfer` |
| `GET …/sftp/transfers` | ws editor, relevant SFTP permissions | Current actor's transfers |
| `POST …/sftp/transfers/{transfer_id}/cancel` | initiating actor | Stop a running copy |
| `POST …/sftp/mkdir` | ws editor | `{path}` → 200 |
| `POST …/sftp/remove` | ws editor | `{path, dir?}` → 200 (`dir:true` ⇒ `rmdir`, else `rm`) |
| `POST …/sftp/rename` | ws editor | `{from, to}` → 200 |

`SftpEntry { name, kind: "dir"|"file"|"symlink"|"other", size, mtime?, perms,
symlink_target? }`.

### Connection sections

| Method & path | Auth | Request → Response |
|---|---|---|
| `GET /workspaces/{id}/connection-sections` | ws viewer | — → `ConnectionSection[]` (the one global tree) |
| `POST /workspaces/{id}/connection-sections` | ws editor | `UpsertSectionReq{name, parent_id?, scope?}` → `ConnectionSection` |
| `POST /workspaces/{id}/connection-sections/reorder` | ws editor | `{ids:[…]}` → 204 |
| `PATCH /connection-sections/{id}` | ws editor | `{name}` → `ConnectionSection` |
| `DELETE /connection-sections/{id}` | ws editor | — → 204 |
| `POST /connection-sections/{id}/move` | ws editor | `{parent_id?}` (null = top-level) → `ConnectionSection` |

### Workspace MCP servers (`.mcp.json` entries)

Per-workspace, user-configured MCP servers that run **natively** (the agent CLI
launches them; Otto governs nothing). They are managed on the MCP Control Plane's
Servers page beside the governed ones — see
[Native and governed servers](./mcp-control-plane.md#311-native-and-governed-servers);
the old Settings ▸ MCP servers page redirects there. *Enabled* native servers are
merged into the workspace's `.mcp.json` (alongside Otto's own managed entries)
when an agent session spawns there. Never auto-enabled: `enabled` defaults `false`, and a server
is only written once you flip it on **and** a session then spawns in the workspace.
`GET/POST /workspaces/{id}/mcp-servers`, `PATCH/DELETE /mcp-servers/{id}`
(`McpServer{name, command, args, env, secret_env_keys, enabled, …}`). `env`
holds NON-secret pairs; put tokens/keys in the write-only `secret_env` map
instead — values are stored in the macOS **Keychain** (never Otto's DB) and
responses return only the key names. Secret values are resolved at agent spawn
but never written into `.mcp.json` (or agy's `.agents/mcp_config.json` or grok's
`.grok/config.toml`): a server with env runs through `/bin/sh` with its
variables in a private 0600 file, `<tmp>/otto-mcp/launch-<cwd>.<server>.env`,
outside the work tree. That file is the one place the plaintext values live on
disk. Otto deletes it when a later spawn in that cwd no longer launches the
server (or the server no longer has env), and deleting or disabling the server
removes its env file from every cwd.

> Database-Explorer engine routes (`/connections/{id}/db/*`) reuse these same
> connection profiles — see [`./database-explorer.md`](./database-explorer.md).

---

## 8. Capabilities & limitations

- ✅ SSH and five database kinds, plus a governed custom CLI profile.
- ✅ One profile feeds three features: terminal session, Database Explorer, Kafka
  viewer — define host/auth/tunnel once.
- ✅ SSH tunnels via the system `ssh` (agent / config / known_hosts honoured),
  both `-L` and SOCKS5 `-D`.
- ✅ SFTP browse/read/transfer with a warm multiplexed connection and a hard
  control-char guard.
- ✅ `prod` / `read_only` write-gating (DB Explorer) with PATCH-safe semantics.
- ⚠️ **Some terminal passwords are in argv** (`warn_argv`) — MongoDB whose
  URI carries a password (`mongosh` takes the URI as an argument). The form warns.
- ⚠️ SFTP transfers touch the **daemon host's** disk (your Mac), not the browser
  client's — intended, since the daemon is local, but worth knowing for remote/PWA
  access.
- A file that isn't UTF-8 text opens as "This is a binary file", not as
  mojibake; Download it instead.
- ⚠️ SFTP text view is capped at **1 MiB**; larger files report `truncated` (use
  Download for the whole file). The view probes the size first and stops the
  transfer once 1 MiB has arrived, so previewing a multi-GB log costs ~1 MiB,
  not the whole file. No in-place file editing.
- ✅ The unified Connections hub lists all database, SSH, custom and Kafka entries.
- ⚠️ Requires the relevant client binaries on `PATH` (`ssh`, `sftp`, `mysql`,
  `redis-cli`, `mongosh`, `clickhouse-client`).

---

## 9. Security model

- **Secrets in the Keychain only.** The SQLite state DB stores an opaque
  `secret_ref` (`conn-<id>`); the secret itself lives in the macOS Keychain and is
  fetched only at open/test time. It is never serialized back to the client.
- **Terminal credential channels.** MySQL/Postgres/Redis/ClickHouse use
  environment variables; SSH uses keys/agent. MongoDB URIs that carry a
  password (inline or via `{secret}`) appear in argv (`warn_argv`; the form
  warns). Native DB tests avoid the CLI argv channel.
- **Test-connect error redaction** scrubs userinfo and `--password`/`-p` argv
  before surfacing stderr.
- **SFTP control-char guard** rejects newline/CR/etc. in any path to block
  `!command` local-shell injection from a hostile remote filename.
- **Loopback by default.** The daemon binds `127.0.0.1:7700`; tunnels and SOCKS
  proxies bind `127.0.0.1:<ephemeral>` too. Don't widen the listener casually.
- **RBAC.** Reads = ws Viewer (`Connections:View`); mutations/transfers = ws
  Editor (`Connections:Edit`). For global connections the same grant answers on
  its own (no workspace to check), and editing/deleting the record takes
  `Connections:Admin`. See [`../MULTI-USER-RBAC.md`](../MULTI-USER-RBAC.md).

---

## Saved credentials, imports and transfers

Renaming or editing a profile preserves advanced settings, including custom
placeholder values, TLS shorthand, unknown TLS/tunnel options and database aliases.
Clearing an exposed field removes that field. Pasting `rediss://` or
`clickhouse+https://` enables required TLS; unsupported non-Mongo URI options produce
a warning instead of silently promising support.

MongoDB URI passwords move into the secret store on save. The visible connection
string keeps `{secret}`; reserved characters in the password are encoded when a
client connects. Existing URI credentials are normalized on read by the Connections
service. If the secret store is unavailable, the read fails without exposing the
URI password. In the edit form, **Test** uses proposed settings and the saved secret
when the password box is unchanged; this requires root and does not save edits.

Right-click a profile and choose **Duplicate without password** to copy its
configuration and protection flags into a new owner-managed profile. Add a password
in the editor. Delegated access rules and the original credential are not copied.
Choose **Import from another tool…** on the empty page or **More actions →
Import connections…** in the header. Pick an installed tool or **From a file…**
to select a supported export. Check the Keychain option if the file includes
passwords. The preview offers **Create new**, **Update existing**, and **Skip** per row.
Unique same-name/kind matches default to Skip; choose Update and its target explicitly
to reconcile an existing profile while retaining its password and unimported settings.

The SFTP browser shows byte progress, elapsed time, status and **Cancel** for each
transfer. Copying has a default ten-minute timeout. Temporary partial files stay
separate until the transfer succeeds; downloads refuse to overwrite an existing
file. Publication briefly shows **finalizing** and completes without cancellation.
If a remote publication cannot be confirmed, **outcome_unknown** means inspect the
destination before retrying. Partial-file cleanup is best-effort after a transport
failure. Jobs survive closing/reopening the pane, but are not resumed after daemon
restart. An initial listing failure stays visible with **Retry**; it does not keep
reconnecting automatically.

SSH configuration chooses the port when the form leaves it empty. Reused SFTP
transports are isolated by user and profile settings, limited to 32, and expire
when idle. Every request and running transfer rechecks current authorization.
Governed transfers to or from daemon-local paths require root; a permission change
stops copying before publication.

## 10. Troubleshooting

| Symptom | Likely cause / fix |
|---|---|
| **Test fails: "Access denied" / "authentication failed"** | Wrong secret, or absent for a kind that needs one. Re-enter the password (omitting it on PATCH keeps the old one). For SSH, ensure the key is in the agent or `identity_file` is correct. |
| **"failed to start mysql/mongosh/…"** | The client binary isn't on the daemon's `PATH`. Install it / fix `PATH` for the launchd environment. |
| **Tunnel: "ssh tunnel exited early" / "administratively prohibited: open failed"** | Bastion `sshd` has `AllowTcpForwarding no`. Enable forwarding on the bastion and reload `sshd`. Also check the jump host's reachability and your key. |
| **SSH test/browse fails right after waking the Mac or switching Wi-Fi/VPN** | SFTP's shared connection (ControlMaster) now sends keep-alives (`ServerAliveInterval=15`, 2 misses) and exits on a dead path; a hung metadata op times out after 60s and resets the master, so **retry** reconnects. Transfers keep their own (≤600s) limit. |
| **Test says "Warning: Permanently added …" / "\*\* WARNING: … post-quantum"** | Older builds surfaced ssh's first notice line instead of the error. The probe now skips those notices — update. |
| **MySQL terminal over *Connect via SSH* says "using password: NO"** | ssh doesn't carry the saved password to the jump host; the client now prompts for it (`-p`). Use the **SSH tunnel** section for password-less sign-in in the Database Explorer. |
| **"ssh tunnel did not become ready within 12s"** | Bastion slow/unreachable, host-key prompt blocking `BatchMode`, or the remote endpoint isn't listening. Verify `ssh user@bastion` works non-interactively first. |
| **MongoDB `+srv` / Atlas won't connect through a bastion** | Atlas requires the **SOCKS5 (`-D`)** path, not a local `-L` forward — used automatically for Mongo. Ensure the bastion can resolve + reach the Atlas member hostnames and that `AllowTcpForwarding` is on. |
| **ClickHouse won't connect on 9000/9440** | Use the HTTP interface — port **8123** (plain) or **8443** (TLS). The native protocol ports aren't supported by the engine. |
| **SFTP: "path contains a control character (rejected for safety)"** | A filename held a control char; this is the injection guard. Rename the remote file from a real shell. |
| **SFTP: 400 "SFTP is only available for SSH connections"** | The connection isn't `kind == ssh`. SFTP is SSH-only. |
| **SFTP download "saved" but file is empty / wrong place** | Remember `get`/`put` hit the **daemon host's** disk; `~` expands to the daemon user's home. If the local path is an existing dir, the remote basename is used. |
| **"opening a global connection requires 'workspace_id'"** | A global connection has no workspace, but the session it opens needs one — pass `workspace_id` in the open body. |
| **403 "global connections need the Connections 'edit' grant"** | The caller isn't root and holds less than `Connections:Edit`. Grant it in **Settings → Users → Feature grants** (`Database:Edit` for the DB Explorer's query path). |

### Diagnose with an agent

When a connection does not connect, **Diagnose with an agent…** asks an agent to
find out why, without leaving the Connections page. The action appears in three
places: under an SSH tab whose session ended (beside the Test result and
Reconnect), in the red "Couldn’t connect" banner over a database tab, and in the
connection form's panel after a failed **Test** (saved profiles only; the form
closes so the thread is visible).

Nothing runs before you agree. The dialog says:

> An agent will run read-only checks ON THIS MAC to find out why *name* (*kind*,
> *host*) does not connect: name resolution, reachability of *host:port*, the SSH
> client’s verbose output, your SSH config for this host, the known-hosts entry,
> loaded keys and key-file permissions. It will not log in to the remote host,
> change any file, or see your password or private key. It asks you before
> anything else.

**Show the checks** lists the exact commands. For an SSH profile (or a database
behind an SSH tunnel, against the tunnel host):

- `dscacheutil -q host -a name <host>` and `dig +short <host>` — name resolution
- `nc -vz -w 5 <host> <port>` — is the port reachable
- `ssh -G -p <port> [-J <jump>] [-i <identity file>] <user>@<host>` — the
  effective SSH config
- `ssh -vvv -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=yes
  -o PreferredAuthentications=none … exit` — the handshake, host key and offered
  auth methods; only the `none` method is tried, so it never logs in, and
  known_hosts is never written
- `ssh-keygen -F <host>` (or `[<host>]:<port>`) — the known-hosts entry
- `ssh-add -l` — keys loaded in the agent
- `ls -l <identity file>` — the key file's permissions, never its contents
- reading `~/.ssh/config`

A database connected directly gets only the name-resolution and `nc` checks
against its host and port.

The thread runs in **approval-required** mode, so every command waits for your
OK in the thread's inline approval. The opening prompt carries the connection's
kind, environment, read-only flag, host, port, user, jump host, identity-file
path, tunnel and TLS mode, plus the Test result (message, hint, `detail`), and
never a password, the stored secret, a connection string, or pasted key or
certificate contents. The agent is told never to read private keys, run anything
on the remote host, edit `~/.ssh/*` or remove a known-hosts entry. If a host key
has *changed*, it says that this can mean an attack and stops. It ends with the
cause, the evidence and the exact fix, and you apply the fix yourself.

If the profile changes while a diagnosis is open, earlier evidence is marked
outdated. Choose **Test again** to check the current saved profile. When you
approve another diagnosis, the thread gets a dated divider identifying changed
settings by category without repeating the previous values.

The thread opens beside the workbench (a full-height sheet on phones and
tablets) with **Test again** and **Edit connection** once the agent finishes.
**Close** keeps it: **Diagnose** on the same connection shows it again, and it
stays in Threads under the **Connections** group (Detach opens it there). The
daemon closes such a thread after 12 idle hours
(`embedded_thread_auto_close_hours`); the next diagnosis reopens it.

---

## 11. Related docs

- [`./database-explorer.md`](./database-explorer.md) — native data access over the
  same connection profiles (schema tree, query, export, `tls`/`params.ssh`).
- [`./message-brokers.md`](./message-brokers.md) — the Kafka viewer, which reuses
  the SOCKS5 (`-D`) tunnel path for MSK.
- [`../MULTI-USER-RBAC.md`](../MULTI-USER-RBAC.md) — per-feature roles
  (`Connections:View` / `Connections:Edit`) and `owner_private`.
- `docs/contracts/api.md` — authoritative endpoint, request, and response shapes.
## Exporting connections to another tool

Open **Settings → Backup & Restore → Export connections** as root. Choose all
workspaces or selected workspaces (global profiles are included in either case),
then choose a format. Password export is off by default. **Prepare export**
returns a list of downloadable files, unsupported profiles and import instructions.
Download each file separately; **Clear prepared export** drops the prepared payload
from the UI. Preparing an export does not contact connection hosts or create
server-side files.

| Format | Connections | Credentials and destination |
|---|---|---|
| Otto JSON | All seven kinds | Complete profile fields and advanced parameters; optional plaintext `password` per profile. Opaque Keychain references are excluded. |
| CSV | All seven kinds | Summary columns plus a `record_json` field containing the complete equivalent profile. Parse that JSON field for a lossless round trip, including quotes/newlines in passwords. Summary values are JSON literals to avoid spreadsheet formula interpretation. |
| MySQL Workbench | Direct MySQL | `connections.xml`, plus an optional credential JSON sidecar for manual **Store in Vault** entry. Workbench passwords cannot be portably imported from its platform vault. |
| DBeaver MySQL | Direct MySQL | Custom CSV import with the MySQL driver; optional password column. |
| DBeaver MongoDB | Direct MongoDB | Custom CSV import with the MongoDB driver, available in supporting DBeaver editions; optional URI/CSV credentials. |
| NoSQLBooster 9+ | Direct MongoDB | Native URI-list text, including replica sets and `mongodb+srv`; `// name` comments retain labels. Use **Connections → Import → From File…** or **From Clipboard (URI List)**. |
| RedisInsight | Direct standalone Redis | Native JSON array, including database index, ACL username, TLS verification and inline certificates. Passwords and inline private keys are included only when explicitly selected. |

Generic exports preserve referenced local paths, custom parameters and command
text; they do not read or bundle SSH/private-key files. Review free-form commands
before sharing a generic export. Default exports remove recognized structured
credential fields and URI passwords without reading the credential store. An
explicit password export fails with reconnect guidance if a saved credential is
missing, and returns a sanitized error if the store cannot be read.

Native exports list incompatible kinds and transports as skipped. SSH tunnels,
unsupported legacy SSL settings and native formats unable to carry required
certificate material use the generic formats instead; exports never silently
downgrade those settings. MySQL TLS mode/verification, `secure: true`, IPv6 hosts,
`db`/`database` aliases and MongoDB URI options are preserved where representable.
Workbench and DBeaver MySQL preserve their supported TLS modes; RedisInsight
accepts inline certificate objects. Review the reported import instructions and
skips before downloading. Exports are limited to 10,000 saved profiles and 32 MiB
and fail rather than truncate.

The native formats were checked against these primary sources:

- [MySQL Workbench configuration files](https://dev.mysql.com/doc/workbench/en/wb-configuring-files.html),
  [platform password vault](https://dev.mysql.com/doc/workbench/en/wb-mysql-connections-vault.html),
  and [official GRT XML fixture](https://github.com/mysql/mysql-workbench/blob/8.0/testing/test-suite/data/connections.xml).
- [DBeaver Custom CSV/XML fields, including password](https://dbeaver.com/docs/dbeaver/Admin-Manage-Connections/)
  and [Custom import wizard](https://dbeaver.com/docs/dbeaver/How-to-import-Connections-from-External-Tools/).
- [NoSQLBooster 9 URI-list support](https://nosqlbooster.com/blog/announcing-nosqlbooster-90/)
  and [official screenshot showing `//` labels and SRV URIs](https://www.nosqlbooster.com/blog/img/import-mongodb-uri-list.png).
- [RedisInsight JSON preconfiguration](https://redis.io/docs/latest/operate/redisinsight/configuration/),
  [export model](https://github.com/redis/RedisInsight/blob/main/redisinsight/api/src/modules/database/models/export-database.ts),
  and [official export format/secret tests](https://github.com/redis/RedisInsight/blob/main/redisinsight/api/test/api/database/POST-databases-export.test.ts).

Automated tests validate serialization, existing Workbench parser compatibility,
credential opt-in and isolated FileStore authorization/error handling. They do not
launch third-party database applications or connect to real database/SSH hosts.


### Upload progress probes

Upload progress requests metadata for the exact owned staging file rather than enumerating its parent directory. Successful probes run at a one-second cadence; failures back off to two, four, then eight seconds, resetting after success. Authorization is still checked on the independent one-second transfer tick. Unavailable progress keeps the last confirmed byte count.

Each probe has a500ms deadline and separate32KiB stdout/stderr limits; timeout, excess output or cancellation kills/reaps that probe’s owned client process. Copy timeout remains1–600seconds. Final publication is separately awaited and retains its existing cancellation/outcome semantics.

Literal path handling follows the [OpenSSH SFTP batch parser and glob implementation](https://raw.githubusercontent.com/openssh/openssh-portable/master/sftp.c): quoted wildcard characters and explicitly escaped braces cannot broaden the probe. Numeric long-list output must name the requested file (normalizing harmless `./` and repeated separators); ambiguous results, directories, and directory-child output are ignored. Local tests exercise special filenames over OpenSSH’s stdio mode without SSH or network connections. These limits bound probe output and waiting, not the remote server’s internal work or an operating-system syscall.
