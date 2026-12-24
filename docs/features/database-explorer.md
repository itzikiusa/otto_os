# Database Explorer

A TablePlus/Navicat-class database browser built into Otto. It connects to
**MySQL, PostgreSQL, Redis, MongoDB, and ClickHouse** — over plaintext, TLS/SSL,
or an SSH tunnel — and gives you a lazy schema tree, per-engine autocomplete,
multiple query tabs (with true multi-statement batches, auto-pagination, and a
structured query-plan panel), a virtualized results grid with approval-gated
inline editing, a visual query builder (joins, filters, GROUP BY, HAVING, sort), a read-only relationship diagram (ERD),
Superset-style ClickHouse dashboards/widgets, and an "examine this with an
agent" hand-off.
Every connection runs locally through the `ottod` daemon; **database credentials
are stored in the macOS Keychain, never in the app's database or in the repo.**

> **Where this lives in the code.** Engine: `crates/otto-dbviewer/`. SSH tunnels:
> `crates/otto-ssh/`. Connection profiles: `crates/otto-connections/` +
> `otto_core::domain::Connection`. UI: `ui/src/modules/database/`. The REST
> contract is authoritative in `docs/contracts/api.md` (DB Explorer engine
> access + saved queries/dashboards/widgets).

---

## 1. Overview

The Database Explorer is its own top-level page in Otto. Its left sidebar is a
**connection picker** (grouped into draggable sections) plus a **schema tree**
and a **Schema / Saved / History** switch — **Saved** queries can be renamed,
updated in place ("Save as new" forks), and searched; **History** has a search
box and a **Load more** pager, and a **This connection / All connections**
switch: *All connections* asks each database connection (the 20 most recently
opened, 50 rows each) for its history and merges it newest first, every row
labelled with its connection, with a connection filter; a connection the user
cannot read is skipped and counted. Opening a row switches to its connection
and opens the statement in a new tab — it never runs (`HistoryAll.svelte`,
`history-all.ts`). Both History views follow statements run anywhere (another
window, an agent, an import) and keep the search, the filter and the scroll
position. The main area is a tab strip —
**Query · Structure · Diagram · Dashboards** — over the active view; a query
tab is edited as **SQL** or **Visual** (the switch beside Run, §6).
The workbench **restores itself on reload** (open connection tabs, the selected
connection, each connection's active view, its open query tabs — pinned ones
first — and the **result view** each tab was left in come back). The page
header shows the active connection’s status and connection details. Results render in one of three views — **Grid**, **Record**
(one record per block) or **JSON** — and the view is chosen for you unless you
pick one: **MongoDB opens in Record**, the SQL engines and Redis in Grid, and
a MongoDB result **wider than N columns** (a per-engine user setting: MongoDB on
at 10, the SQL engines and Redis off) switches to Record so a document is
readable without a horizontal scroll (§5). A wide SQL table stays a grid unless
you opt that engine in.
On a phone, a new tab gives the editor the available space. Running a query
opens the results. Tap **Editor** to see the statement above the rows. Tap
**Results** to hide the grid while editing. At least one pane stays open.
On desktop, drag the Results divider or focus it and press ↑ or ↓ to resize.

**Restore order.** Every restored connection tab appears at once, but only the
**active** one connects in the foreground. The others show a hollow ring ("Not
connected yet — opens on click") and connect **in the background, three at a
time** (the app-wide background request lane), each with its own spinner / red
dot — focus never moves while they warm, so a click mid-restore sticks.
Right-click a warming tab for **Stop connecting**, or an idle one for **Connect
in background**. *Settings → Appearance → Database Explorer → "Connect restored
tabs on click only"* skips the background warm-up entirely.

**Keep-alive.** While the app is visible, every open connection that is
connected gets a `db/test` ping every 4 minutes (*"Keep open connections
alive"*, on by default), so its pool (5-minute idle timeout) and SSH tunnel
stay warm and a dropped connection turns red *before* your next query. When the
daemon restarts (new boot id) every open connection is marked stale: the active
one re-loads its schema in place, the others drop to "Not connected yet" and
re-warm — their open query tabs and results are kept.

You can also dock a connection's full explorer *beside an agent* in the Agents
split ("Open beside agents (split)" from a connection's right-click menu), so an
agent and a live DB sit side by side.

### Working across connections

The **Open connections** strip appears with the first open connection.
Opening and closing more connections keeps it in place. Each connection keeps
its query tabs, drafts and loaded results. Use the tab’s **⋯** menu or
right-click it to edit the connection, inspect processes or open it beside
Agents. The page’s **⋯** menu holds query tools and **Test connection**. An agent alongside the Explorer can work with all of them. Keep each
query's returned `tab_id` to address its original connection after switching.

In the Query workspace, **Compare results** pins a live result beside the
normal editor. Choose an open query tab in **Comparison source**, then select
another connection to work on. The reference shows its connection, environment
and submitted statement, so an unfinished editor draft is not mistaken for the
query that produced the data. **Focus source** brings that query back for
editing; **Clear comparison** removes the reference without closing its tab.
Switching to Structure, Builder or another workbench view hides the comparison;
returning to Query brings back the same pinned source.

The reference is read-only and uses the already loaded result: selecting it
does not execute a query, fetch another page or duplicate rows in memory. A
query rerun updates the reference. Closing the source or losing access removes
its data, including open comparison viewers. On narrow layouts the comparison
stacks within the workbench. It compares the loaded query results; it does not
join databases or prove that entire datasets match.

Combine this with [detachable panes](./detachable-panes.md) to float the agent
while Connections fills the main window or a second display. The ordinary
production safeguards still apply to each connection separately.

Architecture: the Svelte UI talks to `ottod` (loopback `127.0.0.1:7700`) over
HTTP; `ottod` owns the native drivers, resolves each connection's Keychain
secret, establishes any SSH tunnel, dispatches to the per-engine driver, records
query history, and persists saved queries / dashboards / widgets in SQLite.

### Where each piece lives

| Concern | Source |
|---|---|
| Engine orchestration (resolve profile + tunnel, dispatch, history) | `crates/otto-dbviewer/src/service.rs` |
| Engine-agnostic driver contract | `crates/otto-dbviewer/src/driver.rs` |
| Per-engine drivers | `crates/otto-dbviewer/src/drivers/{mysql,postgres,redis,mongodb,clickhouse}.rs` |
| Mongo query parsing + SQL→Mongo translation | `crates/otto-dbviewer/src/drivers/{mongo_parse,mongo_sql}.rs` |
| String-aware statement splitter (multi-statement + write-guard) | `crates/otto-dbviewer/src/split.rs` |
| Query-plan normalizer (per-engine EXPLAIN → `DbQueryPlan`) | `crates/otto-dbviewer/src/plan.rs` |
| File import (batched INSERT / Mongo `insertMany`) | `crates/otto-dbviewer/src/import.rs` |
| Streaming export writer + formats | `crates/otto-dbviewer/src/export.rs` |
| REST routes | `crates/otto-dbviewer/src/http.rs` (+ `crates/otto-server/src/modules.rs` for examine-with-agent) |
| Profile parsing (host/port/TLS/SSH/`secure`) | `crates/otto-dbviewer/src/config.rs` |
| SSH tunnel (`-L` local forward / `-D` SOCKS5) | `crates/otto-ssh/src/lib.rs` |
| Shared types (engine, schema tree, query req/res, capabilities) | `crates/otto-dbviewer/src/types.rs` |
| UI page + components | `ui/src/modules/database/*.svelte` |
| Results orchestrator (toolbar, view switch, filter/sort, pager) + the three views | `ResultsGrid.svelte` → `GridView.svelte` / `VerticalView.svelte` / `JsonView.svelte` (+ `RowDetail.svelte`, `grid-format.ts`) |
| Visual query builder: UI · canvas ↔ model · SQL generator / validator / parser | `QueryBuilder.svelte` · `builder/canvas-model.ts` · `builder/sql-builder.ts` |
| Auto-Vertical per-engine preference (+ legacy migration) | `ui/src/lib/db-view-prefs.ts` (stored by `ui.dbAutoVertical`) |
| Edit flow (pending changes, review modal, doc editor, cell viewer) + per-engine statement builders | `EditFlow.svelte.ts`, `edit-{sql,mongo,redis}.ts` |
| View-mode precedence, tab/pin persistence, connection view memory | `ui/src/lib/stores/database.svelte.ts` (`effectiveViewMode`) |
| Store parts behind the `database` façade: model/statement helpers, connections (open/close, warm-up, keep-alive, the shared `ConnEpochs` stale-response token), schema tree + object search, object operations, query runs (run, cancel, plans, re-attach), workbench persistence, dashboards, DB Assistant, saved queries, history, quick filters | `ui/src/lib/stores/database/{model,statement}.ts`, `{connections,schemaTree,objectOps,queryRuns,workbenchPersist,dashboards,assist,savedQueries,history,filters}.svelte.ts` |
| Shared SQL/filter/error helpers (dialect, `{{vars}}`, filter chips, error normalization, Mongo formatting, grid tab state) | `ui/src/lib/database/*.ts` |
| API client types (mirror the contract) | `ui/src/lib/api/types.ts` |

### Per-engine support matrix

Values are the literal `Capabilities` each driver reports (drives which UI
affordances appear) plus the introspection each driver actually performs.

| Capability | MySQL | PostgreSQL | Redis | MongoDB | ClickHouse |
|---|:--:|:--:|:--:|:--:|:--:|
| `sql` (SQL editor + completion) | yes | yes | no | no | yes |
| `joins` (Builder + ERD edges enabled) | yes | yes | no | no | yes |
| `transactions` | no | no | no | no | no |
| `multi_statement` | yes | yes | yes | yes | yes |
| `cancel` (server-side per-query cancel) | yes | yes | no | yes | yes |
| `explain` (query-plan panel) | yes | yes | no | yes | yes |
| `default_port` | 3306 | 5432 | 6379 | 27017 | 8123 |
| `query_language` (editor mode) | `sql` | `sql` | `redis` | `mongo` | `sql` |
| Schema-tree levels (`schema_levels`) | Database → Table → Column | Schema → Table → Column | Database → Namespace → Key | Database → Collection → Field | Database → Table → Column |
| Builder tab (visual query builder, §6) | yes | yes | — | — (use **Aggregate pipeline…**) | yes |
| Diagram tab (ERD) | yes (FK edges) | yes (FK edges) | — (no Diagram) | yes (cards, no edges) | yes (FK edges) |
| Visual JOIN / FK relationships | yes | yes | no | no | yes |
| Inline editing (approval-gated) | yes (single-table SELECT w/ PK) | yes (single-table SELECT w/ PK) | yes (`GET`/`HGETALL`/`HGET`/`LRANGE`/`SMEMBERS`/`ZRANGE` results) | yes (single-collection find by `_id`; nested fields via dotted `$set`/`$unset`/`$rename`) | yes (`ALTER … UPDATE`) |
| Streaming export to file | yes (sqlx cursor) | yes (sqlx cursor) | no (buffered, 100k cap) | yes (cursor) | yes (HTTP and native streams) |
| File import | yes (batched `INSERT`) | yes (batched `INSERT`) | no | yes (`insertMany`) | yes (batched `INSERT`) |
| Query-plan source | `EXPLAIN FORMAT=JSON` | `EXPLAIN (FORMAT JSON)` | — (no plan) | `explain` (queryPlanner) | `EXPLAIN json=1` (+plain fallback) |
| Triggers browse | yes (`SHOW CREATE TRIGGER`) | — | — | — | — |
| Engine-native query cancel | yes (`KILL QUERY`) | yes (`pg_cancel_backend`) | no-op | yes (`$currentOp` comment tag + `killOp`; needs `inprog`/`killop`) | yes (`KILL QUERY`, HTTP transport) |
| Automatic read `LIMIT` | yes (1000) | yes (1000) | n/a (`SCAN` caps) | n/a (`.limit()`/cap) | yes (1000) |
| Keyset pagination (Next = `_id > last`) | no (`OFFSET`) | no (`OFFSET`) | n/a | yes (`_id` sort only; Prev is offset-based) | no (`OFFSET`) |
| Type fidelity (typed round-trip) | native | native | strings | ObjectId / Date / Decimal128 / Long > 2⁵³ / UUID / Binary / Timestamp | native |
| Default result view | Grid | Grid | Grid | **Record** | Grid |
| Auto-Vertical past N columns (default) | off | off | off | **on, 10** | off |

> **Honesty notes.** `transactions` is `false` for **every** engine: the explorer
> acquires each query from a connection pool, so there is no pinned session to hold
> a `BEGIN…COMMIT` open (the flag was `true` for MySQL/Mongo before with nothing
> behind it). `multi_statement` is `true` for all five (Mongo already ran
> `;`-separated scripts). `cancel` labels whether **Stop** hits the engine or is a
> client-side drop — MongoDB is now engine-side too (§4), Redis remains the one
> client-side drop; `explain` gates the **Explain** query-plan button (hidden for
> Redis).

> **Why the matrix matters for the UI.** The **Builder** and **Diagram** tabs are
> gated on `joins`; Redis (no `db:`-rooted tree, no relationships) gets neither a
> Diagram tab nor FK edges; Mongo gets a Diagram with collection cards but **no
> edges** and a "no relationships" hint. The editor language mode and autocomplete
> are driven by `query_language`; the **Explain** button by `explain`; the **Stop**
> tooltip by `cancel`.

---

## 2. Connecting a database

DB connections are created and managed on the **Connections** page
([guide](./connections-ssh-sftp.md)): **New connection → Database…**, then one of
`mysql`, `postgres`, `redis`, `mongodb`, `clickhouse`. Group profiles with
**New connection → New section…**; sections nest, and **⋯ → Move to section**
moves a profile. Opening a row brings you here, under **Open**; **All** in the
header returns to the list. The results panel appears with the first run; until
then the editor has the whole height. The connection's section path (e.g. `PLATFORM / STG`) is shown on its tab
so the target environment is unmistakable.

A profile stores only **non-secret** parameters in SQLite (`Connection.params`,
JSON); the password/secret is held in the macOS Keychain and the row keeps only
an opaque `secret_ref`. The driver receives a fully `ResolvedConfig` — the
service has already fetched the secret and, if configured, opened the tunnel and
rewritten `host`/`port`.

**Test the connection** with **⋯ → Test connection** at the end of the view bar,
next to the health dot and engine name (shows "Testing…" then a green/red dot;
the version and latency are in the dot's tooltip). It runs a cheap
probe (`SELECT 1` / `PING`) and reports latency and the server version.

**Opening and closing.** A "+" New-connection button sits in the sidebar's
tab strip itself so it's reachable from every side tab (Schema/Saved/History
empty states also carry "Browse connections" / "New connection" actions, and the
sidebar lands on Connections whenever no tab is open). **Closing a connection
tab disconnects for real**: the UI drops the tab from its persisted workbench
(a close clicked while tabs are still restoring wins over the restore) and calls
`POST /connections/{id}/db/close`, which cancels the connection's in-flight
queries, closes the driver's cached pool, and drops the SSH tunnel. A closed tab
stays closed across app restarts.

### Profile parameters

`params` is per-engine but shares a common shape (parsed in
`otto-dbviewer/src/config.rs`):

```json
{
  "host": "db.internal", "port": 3306, "user": "otto", "db": "shopdb",
  "conn_string": "mongodb+srv://app:{secret}@cluster.mongodb.net/shopdb",
  "tls":  { "mode": "required", "verify": true, "ca_cert": "-----BEGIN…" },
  "ssh":  { "host": "bastion", "port": 22, "user": "ec2-user",
            "identity_file": "/Users/me/.ssh/id_ed25519" },
  "secure": true
}
```

- **`host` / `port` / `user` / `db`** — the endpoint. Port defaults per engine
  (3306 / 5432 / 6379 / 27017 / 8123) when omitted. (`db` may also be spelled
  `database`.) A **PostgreSQL** connection targets one database and is browsed
  **by schema**: its tree top level is that database's schemas (`public` first,
  `pg_catalog`/`information_schema` hidden) and the active-database selector maps
  to `SET search_path`. TLS maps `TlsMode` → `PgSslMode`; the tunnel is a plain
  `-L` local forward (single endpoint, like MySQL); a session time zone applies
  via `SET TIME ZONE` on connect. Importing a `jdbc:postgresql://` URL
  (DataGrip/DBeaver) maps to this engine.
- **MongoDB `conn_string`** — a full URI *wins* over host/port. `{secret}` in the
  URI is substituted with the Keychain password at resolve time; a `+srv` URI is
  fully supported (see SSH below).
- **`tls`** — see Plaintext / TLS below.
- **`ssh`** — attach an SSH tunnel (see below).
- **`secure: true`** — shorthand for "TLS required" (used by ClickHouse HTTPS and
  Redis `rediss://`); equivalent to `tls.mode = "required"`.

### Plaintext

The default. No `tls` object and no `secure` flag → the driver connects in the
clear (`TlsMode::Disabled`). Use this for local/dev databases.

### TLS / SSL

Set a `tls` object (or `secure: true`). Modes:

| `tls.mode` | Meaning |
|---|---|
| `disabled` (default) | No TLS. |
| `preferred` | Use TLS if the server offers it; don't fail if it doesn't. |
| `required` | TLS is mandatory. |

Additional `tls` fields: `verify` (default **true** — verify the server cert
against `ca_cert` or system roots), `ca_cert` (inline CA PEM, for private CAs /
RDS bundles), `client_cert` + `client_key` (inline PEM for mutual TLS / X.509
auth), and `server_name` (override the SNI / verification hostname). All three
SQL/document engines honor these:

- **MySQL** — custom CA + client cert/key, verify on/off.
- **Redis** — `rediss://` TLS with an inline custom CA + client cert/key (PEM
  strings, not file paths); `verify:false` flips the `insecure` flag.
- **ClickHouse** — HTTPS over the HTTP transport (custom CA PEM, `verify:false` ⇒
  accept invalid certs) **or** rustls on the native transport (custom root store,
  SNI from `tls.server_name`). Ports are auto-detected: 8123/8443 = HTTP(S),
  9000 = native plaintext, 9440 = native TLS; `"transport":"native"` forces the
  native protocol.
- **MongoDB** — TLS via the connection string or `TlsOptions` (CA file, client
  cert/key, `allow_invalid_certificates` when `verify:false`).

### SSH tunnel

Add an `ssh` object (`host`, `port` default 22, optional `user`, optional
`identity_file` — the SSH agent / `~/.ssh` is used when no key is given; an
empty `user` is resolved the way your terminal resolves it: `~/.ssh/config`
`User`, else your local login name) and the daemon
establishes the tunnel for you, transparently rewriting the endpoint the driver
dials. Tunnels are **cached and kept alive** between operations (idle ones are
evicted after 10 minutes, which kills the `ssh` child), so a stable local
forward keeps the driver's cached connection valid.

Two tunnel shapes are used automatically:

- **MySQL / Redis / ClickHouse** → a **local forward** (`ssh -L`). The driver is
  pointed at `127.0.0.1:<local-port>`, but the *original* host/port is stashed so
  TLS-sensitive drivers (e.g. SNI-routed managed ClickHouse) still present the
  real hostname for SNI/Host while the TCP rides the tunnel.
- **MongoDB** → a **dynamic SOCKS5 proxy** (`ssh -D`). A `mongodb+srv` (Atlas)
  profile resolves its replica-set shard hosts at runtime and Atlas routes by
  SNI, so there is no single endpoint to rewrite; the driver dials each real host
  *through the SOCKS proxy* with the real SNI preserved. This is why Mongo/Atlas
  tunnels behave differently from the other engines.

> **Setup details** — generating keys, `ProxyJump`/bastion configuration, agent
> forwarding, and verifying a tunnel — live in **[SSH connections & SFTP](./connections-ssh-sftp.md)**.
> Here you only *attach* an existing SSH config to a DB profile via the `ssh`
> object above; the explorer reuses the same tunnel machinery.

---

## 3. Schema tree & autocomplete

### Lazy schema tree

The sidebar tree (`SchemaTree.svelte`) loads **lazily** — only the top level is
fetched up front (`GET …/db/schema`); each node's children are fetched on expand
(`POST …/db/schema/children`). A **Filter schema…** box narrows the listing. The
tree shape is per engine:

- **MySQL** — Databases → a **Tables** folder and a **Views** folder (always),
  plus **Procedures** / **Functions** / **Triggers** folders when the database has
  any (each with a count) → individual objects → columns (column listing is
  filterable by name). A routine leaf's detail shows its parameters + `SHOW
  CREATE` body; a **trigger** leaf's detail is `SHOW CREATE TRIGGER` plus
  `{timing, event, table}`. System schemas (`mysql`, `information_schema`,
  `performance_schema`, `sys`) sort last.
- **PostgreSQL** — the connection's **schemas** (`public` first;
  `pg_catalog`/`information_schema` hidden) → **Tables** / **Views** /
  **Materialized Views** / **Functions** folders → objects → columns. Object
  detail synthesizes DDL from the catalog (`pg_get_viewdef` / `pg_get_functiondef`
  / a composed `CREATE TABLE`) with PK / FK / index markers.
- **ClickHouse** — Databases → tables/views (each tagged with its engine; views
  detected) → columns. System schemas (`system`, `INFORMATION_SCHEMA`) sort last.
- **MongoDB** — Databases → collections → **sampled** top-level fields (inferred
  by `$sample`-ing up to 100 documents; system DBs `admin`/`local`/`config` last).
- **Redis** — logical keyspaces (`db0`, `db1`, …, from `INFO keyspace`, each
  showing its key count) → **namespaces** grouped by the prefix before the first
  `:` → keys. Large keyspaces are sampled (a `SCAN`-based sample, capped) and
  flagged with a "type a prefix to filter" hint.

**Query scope.** Click a database or PostgreSQL schema name once to expand or
collapse it. Double-click the name or choose **Use for queries** to select it
for subsequent queries on this connection. The chevron only expands or collapses.
The editor keeps its text and waits for **Run**. PostgreSQL changes the search
path within the connected database. Redis still selects a keyspace on one click.

Clicking a SQL **table or view** shows rows and reuses an
existing preview. Right-click and choose **Select Rows** to open a fresh tab.
Otto runs a plain `SELECT *` without waiting for table metadata. Add an
`ORDER BY` on a unique key if you need predictable ordering across pages.
Choose **Open structure** to inspect the schema. Right-click offers (varies by node kind):

- **Use for queries** selects a database, schema or Redis keyspace. **Clear active database** or **Clear active schema** restores the default.
- **Select Rows (Limit N)** / **Find Rows (Limit N)** / **Get value (VERB)** — run
  immediately against the object (SQL / Mongo / Redis respectively).
- **Send to SQL Editor / Send to Editor** — drop a starter statement
  (`SELECT * FROM … LIMIT N`, `db.coll.find({})`, the read command for a key) into
  the editor without running it.
- **Open structure**, **Explain with agent** (see §9), **Copy name**, **Refresh**.
- **SQL tables only, destructive (danger-styled): Truncate Table… / Drop Table… /
  Drop View…** — these *pre-fill* a query tab; you must press **Run** yourself
  (and, on a guarded connection, confirm — see §13).

For Redis, the keyspace expander has an inline **filter by prefix…** box
(`RedisKeyFilter.svelte`): typing a prefix and pressing Enter re-scans the
keyspace server-side with `SCAN … MATCH <prefix>*`.

### Structure view: indexes (new / edit / drop)

The **Indexes** block of a table's or collection's Structure view
(`StructureView.svelte`) lists every index; clicking a row expands its full
engine-native definition (Mongo's `listIndexes` doc, Postgres' `pg_get_indexdef`
string). Each row also carries **Edit** and **Drop** actions, and the block header
a **New index** button.

Like every other mutating action in the explorer, these **prepare** a statement in
a new query tab — nothing is applied until you press **Run** (and, on a guarded
connection, confirm — see §13).

- **New index** — pick the fields from a **searchable list** (selected fields pin
  to the top in key order — the order is what makes a compound index useful;
  Mongo offers nested paths like `address.city`, and a collection routinely
  samples 60+ of them), optionally name it, add a **Condition** (below) and mark
  it **Unique**, and get a `CREATE INDEX` / `db.coll.createIndex(…)`.
- **Edit** — no engine alters an index in place, so this prepares a **drop +
  recreate**: the builder opens pre-filled from the existing index and emits the
  DROP followed by the CREATE. What the columns-and-unique summary can't carry is
  taken from the stored definition — Mongo key **directions** (`-1`, `"text"`,
  `"2dsphere"`) and options (`sparse`, `expireAfterSeconds`,
  `partialFilterExpression`, `collation`), and the SQL access method (Postgres
  `USING gin`, MySQL `FULLTEXT`/`SPATIAL`). The table is unindexed on that key
  between the two statements.
- **Drop** — one statement, spelled per engine:
  `db.coll.dropIndex("name")` (Mongo), ``ALTER TABLE `t` DROP INDEX `name` ``
  (MySQL/ClickHouse), `DROP INDEX "name"` (Postgres). The primary key gets its own
  form — MySQL exposes it as an index literally named `PRIMARY`
  (`ALTER TABLE … DROP PRIMARY KEY`), and a Postgres index that *backs* the PK
  constraint can only be dropped via `ALTER TABLE … DROP CONSTRAINT`.
- MongoDB's **`_id_`** index can't be changed or dropped, so both actions are
  disabled on that row.

#### Conditions (partial indexes)

A **Condition** narrows *which* rows or documents an index covers — the classic
case being a UNIQUE index that should only apply where a field is actually set.
Add one or more rows (ANDed together), each a field plus one of two operators:
**exists** and **in**. Values for `in` are comma-separated and typed, so
`a, 3, true` becomes `["a", 3, true]` — a stringified `3` would never match.

The three engines that can express this differ sharply, and the generated
statement says which you got:

| Engine | Emitted |
|--------|---------|
| **MongoDB** | native `partialFilterExpression: { f: { $exists: true } }` / `{ $in: […] }` |
| **PostgreSQL** | native `CREATE INDEX … WHERE "f" IS NOT NULL` |
| **MySQL** | **emulated** — see below |
| **ClickHouse** | no equivalent; the section is hidden |

**MySQL has no partial index** — there is no `CREATE INDEX … WHERE`. The
condition is emulated with a **functional key part**: the leading column is
wrapped in a `CASE` that yields `NULL` outside the condition, so those rows never
enter the b-tree (and, for a UNIQUE index, don't collide — MySQL permits many
NULLs). The statement carries a comment saying so, and the builder warns inline,
because the optimizer only uses such an index for queries written with the *same*
expression:

```sql
-- MySQL has no partial indexes; this emulates one with a functional key
-- part. The optimizer uses it ONLY for queries written with the same CASE
-- expression.
CREATE UNIQUE INDEX `idx_orders_status`
  ON `orders` ((CASE WHEN `status` IN ('paid', 'shipped') THEN `status` END));
```

Two round-trip guarantees when **editing** an index that already has a condition:

- **MongoDB** — filter terms this builder doesn't model (`$gt`, `$type`, …) are
  **preserved verbatim** and called out, so an edit never silently widens what the
  index covers. Adding a condition also drops `sparse`, because MongoDB rejects an
  index that sets both it and `partialFilterExpression` (the builder warns).
- **PostgreSQL** — the catalog normalizes predicates (`= ANY (ARRAY[…])`, `::text`
  casts), so an existing `WHERE` is kept as **text** rather than parsed back into
  rows; it is shown, and replaced only if you add conditions of your own.

### Per-engine autocomplete (smart & context-aware)

The editor requests suggestions from `POST …/db/completion` (debounced ~120 ms;
or explicitly on **Ctrl+Space**). It also opens **automatically** when you type a
`.` (member access — `alias.`, `db.coll.`, or a Mongo embedded `x.`) or a space
right after a clause keyword (`from `, `where `, `and `, …). Each request carries
the text **before** and **after** the cursor; the daemon parses it to decide what
you actually want and ranks the results so the useful ones come first.

**What "smart" means:**

- **Intent by clause.** After `FROM`/`JOIN`/`UPDATE`/`INSERT INTO` you get
  **tables/collections**; after `WHERE`/`AND`/`OR`/`ON`/`HAVING`/`SELECT`-list you
  get **columns**; a qualified `alias.` / `table.` narrows to that one table's
  columns. The `FROM` list is resolved from the *whole* statement, so a column in
  the `SELECT` list still knows its table even though `FROM` comes after the cursor.
- **Indexes first.** Columns are ranked by index membership — **PRIMARY KEY →
  UNIQUE → other index → plain** — via a `score` the editor maps to CodeMirror's
  `boost`. So in a `WHERE` the columns you'll actually filter on float to the top.
  (ClickHouse uses `is_in_primary_key` / data-skipping indexes; the ORDER-BY/PK
  columns lead.)
- **Mongo, including embedded fields.** `db.` → collections; `db.coll.` → methods
  (`find`/`aggregate`/…); inside `find({ … })` or a pipeline stage at a **key**
  position → that collection's fields, **index fields first** (from `listIndexes`),
  then sampled fields. Embedded paths are first-class: an index on `address.city`
  offers **`address`** first, and once you type `address.` it offers
  **`address.city`** / `address.zip` (nested paths are sampled up to depth 3). A
  dotted key is inserted **quoted** (`{ "address.city": … }`) because the bare form
  is a Mongo parse error; a simple key inserts bare. When no database is selected
  yet (a connection with no default db), Mongo falls back to the first user database
  so `db.` still lists collections instead of nothing.
- **Mongo in the SQL dialect, too.** The Mongo runner also accepts
  `SELECT … FROM <coll> WHERE …` (translated to `find`/`aggregate`), so completion
  speaks SQL there as well: `FROM` → **collections**, `WHERE` → that collection's
  **fields, index-first** (an embedded `WHERE address.` still refines to
  `address.city`) — exactly like MySQL/ClickHouse, never the collection list.
- **Never worse than before.** Anything the heuristic doesn't recognise falls back
  to the old keyword + function + table dump, so completion always returns
  *something*.

**Fast & cached.** The schema each engine needs (databases, tables/collections,
index-ranked columns) is introspected **once per connection + database** and
reused for every subsequent keystroke — only the cheap text analysis runs per
keystroke. The snapshot is held **until you refresh** (the schema tree's
**Refresh** button / context-menu — which now also clears this cache via
`POST …/db/completion/refresh`), with a ~5-minute TTL as a self-heal safety net.
Mongo samples a collection's fields only when that collection is in context, then
caches them.

**The tree follows schema changes.** A `CREATE`, `ALTER`, `DROP` or `RENAME` run
through Otto, by anyone, by an agent or as an approved database change, sends a
`db_schema` cue: the branches that are open are read again and stay open, and
the completion snapshot is dropped. A connection that is open but not on screen
is read again when you return to it. Changes made outside Otto are found by a
quiet look every 2 minutes, at the tree while the Tables view shows and at the
table while the Structure view shows. Redis key lists are never rescanned by
timer; use **Refresh**.

**Bounded per keystroke.** The daemon drops items that can't match the word being
typed (an in-order, case-insensitive character match — never stricter than the
editor's own fuzzy filter) and returns at most **1,500** items, best score first;
a capped answer is flagged `truncated`, and the editor then re-asks on the next
key instead of filtering a clipped list. A word typed while a request is still in
flight (a cold snapshot build on a remote DB) is served by that one request — the
editor no longer cancels and re-sends on every key; the snapshot build itself runs
detached, so it completes and is cached even if nobody waits for it.
**Access-enforced connections** complete the same way — context-aware and PK-first
— from a snapshot of what the caller may browse (its authorized schema graph,
≤ 300 tables), cached per user + schema for ~60 s and cleared by **Refresh**.

What each engine contributes to the candidate pool:

- **MySQL** — ~50 SQL keywords, ~65 functions, plus live database / table /
  index-ranked column names from `information_schema`.
- **ClickHouse** — ~60 keywords, ~100+ functions, plus live database / table /
  column names from `system.*` (primary-key & skip-index columns ranked first).
- **MongoDB** — ~60 query/aggregation **operators**, the collection **methods**,
  collection names, and index-first sampled field **paths** (incl. embedded).
- **Redis** — the ~80 Redis **commands** (static; no per-keystroke keyspace scan).

---

## 4. Query tabs, running queries, LIMIT, cancel

### Multiple query tabs

The **Query** view (`QueryEditor.svelte`) has a tab strip: each tab is an
independent statement + result. Add tabs with the **+** button (⌥⌘T); close with
the **×** (hidden when only one tab remains) or ⌥⌘W; **double-click** a tab to
rename; ⇧⌥⌘W reopens the last closed tab. A tab shows a pulsing dot while
running and a red dot on error. Tab titles auto-derive (explicit name → the
table after `FROM`/`UPDATE`/`INTO` → a verb snippet → "Query N"). Each tab also
remembers its **result view** (Grid / Record / JSON — §5): the view is stored
with the tab, so switching tabs never resets it, and **⇧⌘V** cycles
Grid → Record → JSON on the active tab.

**Right-click a tab** for **Pin tab / Unpin tab**, **Rename**, **Close others**
and **Close all**. A **pinned** tab (📌 glyph, no ×) survives *Close others* /
*Close all* and refuses × / ⌥⌘W with an "Unpin to close" toast until you unpin
it — the two bulk actions say "(keeps pinned tabs)" whenever a pin exists.
Pinned tabs group at the front of the strip; pins, tab order, statements,
variables and view picks are all persisted per connection (`otto_db_tabs`), so
a pinned tab is still there after a reload or an app restart. Closed tabs'
running queries are cancelled (server-side too) exactly like a single close.

**Undo history per tab.** Each tab has a stable id (`uid`, persisted with the
tab) and its editor state — undo/redo history, selection, scroll — is kept in a
shared store (`lib/editor-history.ts`) that outlives the editor: ⌘Z still works
after Query → Structure/Diagram → Query, a Kafka/SSH pane round trip or leaving
the page. It is also written to **IndexedDB** (2 s after the last edit, flushed
on page hide) so undo survives a **reload**, as long as the tab's text is
unchanged; an entry over 512 KB keeps only the text, the total is capped at
10 MB, and a closed tab's history is deleted. **Masked tabs never persist their
history** (it holds every string typed or pasted); theirs lives in memory only.

**Clipboard history (⌥⌘V).** Copies made *inside Otto* — result cells/rows/JSON
(the grid's Copy actions) and copy/cut in the query editor — go into a 50-entry
ring (≤ 64 KB each, deduped, IndexedDB). **⌥⌘V** in the Query view (or the copy
icon in the editor toolbar) opens a filterable list and inserts the pick at the
cursor as one undoable edit. Copies from a **masked** tab are never recorded.
All windows of one browser or app share the ring: a copy in one shows in the
others, and the on/off switch applies to all of them.
The webview cannot read the macOS clipboard history, so other apps' copies are
not in it. *Settings → Appearance → "Clipboard history"* turns it off (and
clears it).

### Running a query

Press **Run** (the toolbar button) or **⌘↵ / Ctrl+Enter** — this runs the
**selection** if there is one, else the **statement under the cursor**. To run
the whole buffer as one **multi-statement batch**, use **Run all** (appears when
the buffer holds >1 statement) or **⇧⌘↵**: the backend splits the script with a
string/comment-aware splitter and returns **one result set per statement** — the
grid shows a segmented **Result 1…N** switcher (tooltip = the statement; a red
dot marks an errored entry). Execution stops at the first failure and the
completed results are still returned. While a query is in flight the grid dims
under a **running overlay** (elapsed seconds + Cancel); **Esc** cancels. The
elapsed time counts from the run's stored start (`pending.startedAt`, persisted
with the tab; for a run this page didn't start, backfilled from
`query-status`'s `elapsed_ms`), so switching tab, connection or view — or
reloading — no longer restarts it at 0s. When a
bare SELECT was auto-limited, the footer grows a **pager**
(`‹ Prev · rows a–b · Next ›`) that re-runs server-side with `OFFSET`/`skip`
(with an "unordered" hint when the statement has no `ORDER BY`; an explicit
user `LIMIT` disables it; on MongoDB **Next** walks the collection by `_id`
instead of `skip` — see §5). **Next** is enabled only when the server saw a
row past the page (`truncated`), so a full last page doesn't offer an empty
next one; an empty page past the first says "No more rows". **Stop** on a run
of a different statement clears the old result instead of leaving it under the
new statement (a stopped page of the same statement keeps the page on
screen). **⋯ → Keyboard shortcuts** lists every shortcut
(⌘↵, ⇧⌘↵, ⌘S save, ⇧⌘F format, ⇧⌘V cycle the results view, Esc cancel, ⌥⌘→/←
switch query tabs, ⌥⌘T new tab, ⌥⌘W close tab, ⇧⌥⌘W reopen). The toolbar's
first row is **Run** (the one primary action), **Run all** (when the buffer
holds several statements), **Save**, **Ask AI ▾**, **Format** (icon) and **⋯**;
the less frequent actions — **Run on…**, **Query plan (EXPLAIN)**, **Wrap long
lines**, **Paste from clipboard history…** (⌥⌘V) and **Keyboard shortcuts** —
live in **⋯**, and every shortcut still works. In detail:

- **Save** — name and store the statement as a workspace **saved query** (visible
  in the sidebar's **Saved** switch; see §11).
- **⋯ → Query plan (EXPLAIN)** — opens the **query-plan panel** (§4c): a normalized EXPLAIN tree
  with red badges on costly access patterns. Hidden for Redis (no plan surface);
  falls back to the raw-`EXPLAIN`-into-the-grid path if a plan can't be normalized.
- **Format** — beautify the statement. Engine-aware: SQL engines use sql-formatter,
  **Mongo** uses a structural JS/JSON re-indenter (`db.coll.op({…})` / pipelines —
  the SQL formatter can't parse it), Redis (one-line commands) is a no-op.
- **Ask AI ▾** — the ONE AI entry point (it replaced the separate *Ask Otto* and
  *Ask in English* buttons, which opened the same DB Assistant panel and differed
  only in the task line sent to the agent). The menu picks the task: **Write a
  query from plain English…** (`nl`), **Ask about this database…** (`ask`), and
  **Explain this query** / **Optimize this query** (`investigate`, seeded with
  the selection, else the whole buffer). See §9.
- **Variables** — a statement may reference `:name`, `{name}` or `{{name}}`
  placeholders; the bar under the editor holds a value + type (`string` quoted /
  `number` raw / `raw` verbatim) per variable, per tab. **Running with a missing
  value prompts for it** (a small **Query variables** dialog, one row per
  unfilled name, Enter runs) instead of failing; opening a **saved query** that contains
  placeholders opens the same prompt straight away. Values are persisted with
  the tab.
- **Active database** selector — scope queries to a DB (or a Redis keyspace) so
  you can drop the `db.` prefix.
- **Query settings** (gear; a dot marks any non-default value) holds:
- **Row limit** — the automatic row cap (below).
- **Statement timeout…** (ms) — per-statement wall-clock timeout (MySQL
  applies it as a `MAX_EXECUTION_TIME(ms)` hint; blank/0 = no limit).
- **Mask sensitive values** — when on, the **server** runs result cells through
  `otto_core::redact` before they leave the daemon (emails, tokens, keys); the
  toolbar shows a **🔒 Masked** chip (click to turn it off). Raw values never
  reach the browser.

**Syntax highlighting.** The editor colours your query by engine: **SQL** for
MySQL/ClickHouse, a small **Redis** highlighter for Redis, and **JavaScript** for
Mongo — native Mongo queries (`db.coll.find({…})`, aggregate pipelines, BSON
literals) are JS-shaped, so JS highlighting reads naturally (the SQL subset Mongo
also accepts still renders fine).

### When a query fails: the error panel

A failed run replaces the grid with an **error panel** built for reading, not
for parsing:

- **Headline** — one line saying what failed (`Unknown column \`nme\`.`,
  `Table \`default.userz\` doesn't exist.`, `Can't reach ClickHouse at
  10.0.3.4:8123 (connection refused).`), with the engine's code as a chip
  (`Code 60 · UNKNOWN_TABLE`, `Error 1054 · 42S22`, `42703`, `2 BadValue`).
- **Cause** and **hint** — the server's detail (Postgres `DETAIL`, a Mongo
  duplicate key, the rows a ClickHouse query had streamed before it failed) and
  what to do next (check the tunnel, raise the ⏱ timeout, use `uniq` instead of
  `uniqExact`, …).
- **Did you mean** chips — for an unknown column/table/operator/command: the
  server's own suggestion (ClickHouse `Maybe you meant`, Postgres `HINT`), else
  the nearest names from the connection's **already-cached autocomplete schema**
  (no extra query), else a static list (Mongo operators, Redis commands).
  Clicking a chip replaces the name in the editor as one undoable edit (⌘Z).
- **Caret excerpt** — the failing line with a caret under the reported column
  (Postgres `POSITION`, ClickHouse `line X, col Y`, MySQL `at line N`). A
  position past the statement shows no caret rather than a wrong one.
- **Show full error** — the untouched text, with **Copy**. **Ask AI to fix**
  still sends the full text.

A query that fails in a **background** tab toasts only the headline.

The daemon does the cleaning before the text leaves it: ClickHouse stack traces
and `(version …)` banners are dropped (native traces go to the debug log), long
`Expected one of:` lists are cut to six, Mongo's `labels/source/server response`
dump is removed, and Postgres/MySQL keep what sqlx's `Display` threw away as
tagged lines (see §11). A ClickHouse query that fails **after** streaming
started is reported as that failure, never as a success with partial rows or a
JSON parse error.

### Run on multiple targets ("Run on…")

**Run on…** in the query toolbar runs the **selection** (else the whole buffer)
on several targets and/or once per parameter value — e.g. one `ALTER TABLE` on
ClickHouse **stg + prod**, each with 2–3 schemas that should hold the same
tables, or a Mongo script with a `brand` parameter over `1, 2, 3, 4`. Every
run is separate, with its own status, result and error. The sheet has four
steps:

1. **Setup.** *Targets*: tick connections of the same engine as the current
   one (each with its environment badge) and, under each, the databases /
   schemas / Redis keyspaces to hit (none ticked = the connection's default
   database). *Parameters*: every placeholder in the script — the same
   `:name` / `{name}` / `{{name}}` syntax as the Variables bar, pre-filled from
   it — takes a value list (comma-separated, or one per line) and a type:
   `string` (quoted and escaped for the engine), `number` (must be a number —
   anything else is refused, never pasted in) or `raw` (verbatim). Several
   parameters combine as a matrix, and the matrix runs on every target
   (targets × values, up to 200 runs). *Options*: one at a time (default) or
   2 / 4 / 8 in parallel; **Stop at the first failure** (default on) vs keep
   going; rows kept per run (default 500). ClickHouse adds **ON CLUSTER for
   DDL**: auto-detect per target (default) or off.
2. **Preview.** The daemon plans the run and shows the **exact final
   statement of every run** — placeholders substituted, `ON CLUSTER` injected —
   with **write**, **needs confirm** and **ON CLUSTER ×n** tags. Nothing has run
   yet. For ClickHouse a *Clusters* list shows per target what was detected
   (`ON CLUSTER main (from the {cluster} macro)`, *Single node*, *Replicated
   database — DDL replicates itself*, *Several clusters — pick one*…) and lets
   you override it: Off, one of the detected clusters, or any other name;
   **Update preview** re-plans.
3. **Confirm** (only when a run writes to a **production or read-only**
   target). Every such run is listed with its target and final statement; type
   the connection's name (one guarded connection) or `RUN <n>` (several) to
   start. Nothing runs partially: without this confirmation the daemon refuses
   the whole multi-run up front. The confirmation is not an access grant: an
   access-enforced production / read-only connection still refuses a direct
   write (it needs an approved reviewed change) — the preview warns about it.
4. **Results.** A live summary (`3 ok · 1 failed · 2 pending`), a progress bar
   and one row per run (status, duration, rows / affected, error). Click a row
   for its final statement and the first 200 rows of its result; **Open in a
   new tab** loads that statement into a query tab. **Stop** cancels the runs in
   flight (engine-native, as the editor's Stop) and the pending ones.

The multi-run executes in the daemon, so closing the sheet does not stop it —
**Recent** at the top of the next **Run on…** reopens it (kept for 30 minutes
after it ends; results are in daemon memory only). Each run is also an
ordinary **History** row on its own connection.

**How ClickHouse cluster detection works.** When the script has DDL, each
`auto` target is probed read-only: the database's engine (`Replicated` /
`Shared` — ClickHouse Cloud included — replicate DDL themselves and reject
`ON CLUSTER`, so nothing is injected), the `{cluster}` macro (used when
`system.clusters` lists it), and `system.clusters` itself — where a cluster
counts only with more than one host and a non-loopback one, because stock
single-node servers list localhost-only `default` / `test_*` clusters. One
real cluster is used; several are reported for you to pick. `ON CLUSTER` goes
only into CREATE / ALTER / DROP / TRUNCATE / RENAME / EXCHANGE / ATTACH /
DETACH / OPTIMIZE statements (after the object name), never into INSERT /
SELECT / DELETE / UPDATE; a statement that already says `ON CLUSTER`, a
TEMPORARY table and other DDL (users, roles…) are left as written and listed
under *Not rewritten*.

**Limits.** One engine per multi-run; ≤ 50 targets, ≤ 200 runs, ≤ 8 in
parallel, ≤ 10 000 rows kept per run (and ~32 MB of rows per multi-run — past
it a run keeps its status and counts only). The sheet shows the first 200
rows of a result. Agents can use the same endpoints (`docs/contracts/api.md` →
"DB Explorer — multi-target runs"); `read_only: true` refuses any write.

### From an IDE `.sql` file

The IDE runs a `.sql` file's statement (or the whole file) on a saved MySQL,
PostgreSQL or ClickHouse connection chosen once per file, and shows the result in
this results grid, read-only, in its **SQL** dock tab (docs/features/ide.md
§14c). It is this same `POST …/db/query` run: the pre-run confirms, Read-only,
Production and reviewed-change guards apply unchanged, and History records it.

### MongoDB: distinct values

Run `db.users.distinct("country")` or add an optional filter:
`db.users.distinct("profile.country", {active: true})`. The JSON command form is
`{collection: "users", op: "distinct", field: "country", filter: {active: true}}`.
These are read-only commands and require no mongosh installation. Each distinct
value appears in a `value` column, preserving its BSON type in the grid.

The row selector caps the displayed values. MongoDB returns distinct values in
one response (subject to its BSON response limit), so this operation has no cursor
pagination. Use an aggregation for larger sets. The native path does not accept chained methods or a third options argument;
shell expressions with options use the mongosh fallback described below. Query plan and streaming **Export all
rows** support find/aggregate only; downloading the displayed grid still works.
Request timeouts and tracked-query cancellation also apply to distinct.

### Native commands and shell fallback

MongoDB `count()` uses the native legacy count command, while `countDocuments()`
uses the driver's document-count operation. They retain their server semantics
and are not rewritten into each other; prefer `countDocuments()` for new queries.

MySQL uses the text protocol for console statements, including `USE`, `CALL`,
prepared-statement commands and administrative statements. A batch shares one
connection, so `BEGIN; …; COMMIT` and temporary tables work within that batch.
MySQL client `DELIMITER` directives on their own lines preserve stored-program
bodies; the editor sends such a script together. Separate Run actions do not
retain session variables, transactions or temporary tables. `LOAD DATA LOCAL
INFILE` and `LOAD XML LOCAL INFILE` transfer the explicitly named file from the
Otto host for a root caller (the same host-file permission as Import). Files must
be regular files within the 100 MiB import bound; the server must permit LOCAL
INFILE. Native FIELDS/LINES/SET semantics are preserved. The transfer uses a
separate connection and rejects a server request for any other filename. MySQL
scripts containing the `LOCAL` keyword use an operation-owned connection
for an authorized root caller, so a later LOCAL INFILE statement still works
after SQL-mode changes. These scripts add connection setup overhead; ordinary
queries retain the shared pool.

Mongo shorthand runs natively when its arguments have a faithful native mapping.
Other shell expressions, such as `findOne`, cursor `skip`, or method options,
fall back to installed **mongosh** against the same connection and selected
database. Cursor expression results are capped for display, and scalar/document
results retain Extended JSON types. Fallback occurs only after a native parse
failure, never after a database error, so a failed write is not retried.
Unknown shell expressions count as writes for connection policy because their
JavaScript cannot be proven read-only. Explicit read-only execution refuses them.
The ordinary authorized console can run them. Missing mongosh returns an install
hint. Native JSON commands and SQL translation errors do not fall back to JavaScript.

SQL-to-Mongo remains a convenience subset, not a SQL engine. Unsupported SQL
constructs produce errors rather than silently discarding their semantics.
Mongo query plans and streaming exports still require native find/aggregate;
downloading displayed results works for shell results too.

### MongoDB: running full mongosh scripts

Pasting a real **mongosh script** — variables, functions, control flow,
`db.getSiblingDB(…)`, `print(…)` (think a seed/bootstrap `.js` file) — into a
Mongo query tab runs it through the **actual `mongosh` CLI** rather than the
explorer's command parser: the statement is detected as a script
(`types::looks_like_mongosh_script` — line-anchored and comment-aware, so a
multi-line `insertOne({…})` body or JSON command is never hijacked), written to
a temp `.js` file, and executed as `mongosh <uri> --quiet --file …` against the
**same resolved endpoint** the native driver uses — including the SSH tunnel
(the SOCKS5 proxy rides the URI as `proxyHost`/`proxyPort`, which mongosh
honors), TLS material, credentials and the selected database. The shell's
stdout comes back as the result grid (one line per row); a non-zero exit
surfaces the tail of both streams as the error.

- A script **always classifies as a write** — arbitrary JS can't be proven
  read-only — so the production typed-confirmation gate applies (a Read-only
  connection refuses it) before anything runs, and the MCP read-only surface refuses scripts outright.
- Needs the `mongosh` CLI on the daemon's PATH (`brew install mongosh`) — the
  same binary Otto's Mongo **terminal sessions** spawn. The moment the editor
  detects a script it shows a **notice bar** ("mongosh script detected — Run
  executes it through the real mongosh CLI") and probes `GET /db/mongosh` for
  the binary: ✓ + version when present, or the install hint inline **before**
  you run — a missing binary is never a silent failure or a surprise run-time
  error.
- **Run sends the WHOLE buffer** for a script. A script is indivisible — the
  usual "run the statement under the cursor" split (on top-level `;`) would cut
  real JavaScript into fragments that share no scope, so ⌘↵ used to execute the
  leading `const …;` alone (silently doing nothing) or a middle fragment that
  died on a variable defined earlier in the file. Select a region first if you
  genuinely want to run only part of it; "Run all" is hidden for scripts because
  the plain Run already is one.
- Scripts are capped at 30 minutes (an agent's have no time limit) and 10,000 output lines (truncated badge
  beyond).
- `show collections` / `show tables` and `show dbs` / `show databases` run as
  `db.getCollectionNames()` and `db.getMongo().getDBNames()` (mongosh only
  understands its `show` helpers interactively). A string result prints bare,
  one per row, without JSON quotes.

### Automatic read `LIMIT`

To avoid scanning a huge table by accident, a read with **no explicit `LIMIT`**
gets a cap appended automatically. The **Limit** dropdown offers **100 / 500 /
1,000 / 5,000 / 10,000 / 50,000 / All** (default **1,000**; "All" = no cap). The
SQL drivers inject `LIMIT n` *conservatively* (`inject_row_limit`):

- Only `SELECT` (incl. `WITH … SELECT` and a parenthesized `(SELECT …)`) is
  rewritten. `SHOW` / `DESC` / `DESCRIBE` / `EXPLAIN` / `EXISTS` return rows but
  **reject** a trailing `LIMIT`, so they're left untouched.
- Statements that already constrain rows (`LIMIT n`), span multiple statements, or
  use a clause where a trailing `LIMIT` would be invalid/ambiguous
  (`FORMAT`/`SETTINGS`/`INTO OUTFILE`/`INTO DUMPFILE`/`FOR UPDATE`/`FOR
  SHARE`/`UNION`/`LIMIT BY`) are left exactly as written.
- An identifier like `rate_limit` is *not* mistaken for a `LIMIT` clause.

Drivers fetch `n+1` rows internally to know whether the result was clipped; the
grid surfaces a **truncated** badge + **Full Export** affordance when it was.
Redis caps by `SCAN` sampling instead (key-list caps, bounded SCAN rounds);
Mongo applies the cap via the cursor's `.limit()`.

### Cancelling a running query

While a query runs, the **Run** button becomes **Stop**. Cancellation is
**engine-native** and runs on a *separate* connection (you can't `KILL` on the
blocked one): the client sends a `query_id` with the run; **Stop** posts that id
to `POST …/db/cancel`, and the service issues:

- **MySQL** → `KILL QUERY <connection-id>` (captured from `CONNECTION_ID()`).
- **PostgreSQL** → `pg_cancel_backend(<pid>)`.
- **ClickHouse** → a separate `KILL QUERY` targets the HTTP query ID or the
  native operation's unique marker.
- **MongoDB** → every native `find` / `aggregate` / `count` / `distinct`
  is tagged with a unique server-owned **comment** (`otto:<execution_id>`); **Stop** runs
  `$currentOp` on a second connection, matches `command.comment` against that
  tag and issues `killOp` for each matching op id. Best-effort: it needs the
  `inprog` and `killop` privileges — without them the cancel logs a warning and
  succeeds as a client-side drop (the query keeps running on the server until it
  finishes). Writes and full mongosh **scripts** are not tagged, so they cannot
  be cancelled server-side.
- **Redis** → no engine-native per-query cancel; cancel is a **no-op success**
  (the UI just drops the in-flight request).

Cancelling an unknown / already-finished query, or one that belongs to a
different connection, is always a benign `204` — never an error.

### Processes (what is running on the server)

Connection tab → **⋯** → **Processes…** (MySQL, PostgreSQL, ClickHouse and
MongoDB) opens a small panel listing what runs on the server now — id, user,
database / namespace (PostgreSQL / MongoDB), time, state and the statement —
with **Refresh** (`ProcessList.svelte`, `process-list.ts`). Redis has no list.
The header counts the sessions running a statement (not an idle PostgreSQL
session or a MySQL `Sleep` connection) and is hidden when the list failed to
load. The table fits the dialog: the query column takes the spare width and
ellipsizes (hover for the whole statement).

- **Listing is read-only.** One fixed statement per engine goes through
  `…/db/query` with `read_only: true`, so the server classifies it as a read
  and runs it in the engine's native read-only mode — it works on a Read-only
  connection. These exact listings, sent read-only, are **not recorded in query
  history** (`service/process_list.rs`); the same text typed into the editor is.
  - MySQL `SHOW FULL PROCESSLIST`; ClickHouse `SELECT … FROM system.processes`
    (the panel drops its own listing query).
  - PostgreSQL `SELECT … FROM pg_stat_activity`: client sessions plus busy
    background workers, the time in the current state, wait event, client
    address, and the statement capped at 4,000 characters. It uses only the
    built-ins restricted SQL allows, so it also runs on an access-enforced
    connection; the panel drops its own session by its query text. Another
    role's session reads `<insufficient privilege>` in PostgreSQL unless the
    login has `pg_read_all_stats` (or is superuser): the row shows **Hidden by
    PostgreSQL** and a notice above the table names the missing privilege.
  - MongoDB: the JSON aggregate
    `{"collection":"$cmd.currentOp","pipeline":[{"$currentOp":{"allUsers":true,"idleConnections":false}}]}`
    — the classifier reads it as a plain aggregate (a read), and the driver
    (`drivers/mongodb/processes.rs`) runs it as `$currentOp` on `admin`. Columns
    `opid, user, client, ns, op, secs_running, waiting_for_lock, desc, command`
    (command text capped at 2,000 characters). A login without the `inprog`
    privilege is refused `allUsers`; the driver retries for its own operations
    and sets the result `message`, which the panel shows as a notice.
- **Kill asks first.** Each action opens a confirm that says what happens,
  names the connection, the user and the statement, and shows the exact
  statement Otto sends:
  - MySQL `KILL QUERY <id>`; ClickHouse `KILL QUERY WHERE query_id = '…' ASYNC`
    (the statement, not the connection).
  - PostgreSQL **Cancel** → `SELECT pg_cancel_backend(<pid>)` (the default:
    the session stays) and **Terminate** → `SELECT pg_terminate_backend(<pid>)`
    (closes the session; its transaction rolls back). A pid is accepted only as
    a positive int4. A `false` result (the pid has gone) is reported as
    "nothing to stop", not as success; a refusal (`permission denied …`) shows
    the server's message.
  - MongoDB **Kill** → `{"killOp":1,"op":<opid>}`: a mongod opid as a JSON
    number, a mongos `"<shard>:<n>"` as a string. The driver checks the opid
    and passes it to `killOp` as typed BSON; anything else is a 400.
- **A kill is a write, with every write rule.** It goes through the same
  `…/db/query` path as any write, so the classifier decides — `KILL` is not a
  read keyword, `pg_cancel_backend` / `pg_terminate_backend` are side-effect
  built-ins (`access::function_has_side_effect`), and `killOp` is not a
  parseable Mongo read. A **Read-only** connection refuses it (Kill is not
  offered there either); a **production** connection takes its typed
  confirmation, which an agent credential can never give; a read-only run
  (MCP) refuses it; and it leaves a query-history row as its audit trail.

---

## 5. Results grid

Results render through one orchestrator (`ResultsGrid.svelte` — toolbar, view
switch, client-side filter/sort, selection bar, pending-edits bar, footer pager)
over three interchangeable views of the same rows:

- **Grid** (`GridView.svelte`) — a **virtualized** columnar table: only the rows
  in view are in the DOM, so 100k-row results scroll smoothly. Past 40 columns
  the **columns** are windowed too: each row mounts only the columns near the
  viewport (spacer cells stand for the rest; the header keeps every column), so
  a 300-column ClickHouse result scrolls like a narrow one. The sticky
  header has two lines (name, then type); numbers are right-aligned in tabular
  figures; `NULL` renders as a dim italic **NULL**. Drag a header's edge to
  resize (double-click to fit), drag the header itself to **reorder** columns.
  Complex cells (objects/arrays) show as compact JSON with click-to-expand (or
  *Expand JSON cells* in the ⋯ menu for all of them). Two toolbar toggles:
  **Filter row** (a box under every header — contains, `=exact`, `>n`/`<n`,
  `NULL`/`!NULL`, client-side over the loaded rows) and **Row detail** (a side
  panel with the record under the grid cursor, one field per line, with copy and
  ‹ › stepping).
- **Record** (`VerticalView.svelte`) — **one record per block**, each field on
  its own `field: value` row, nested documents rendered as nested rows (below).
  The Postgres `\x` / ClickHouse `FORMAT Vertical` way of reading a wide or
  ragged record.
- **JSON** (`JsonView.svelte`) — **one JSON object per row**: each row is its own
  bordered, numbered, copyable block rather than a single big array, so row
  boundaries are unmistakable.

The server payload is identical in all three — only the rendering differs. The
Record and JSON views are not virtualized (one document can be enormous on its
own), so they draw records in **batches** (a "Show N more" button grows the
window; 500 is the hard ceiling per view). A **Search rows…** box filters the
current view in every mode. The status bar under the result is one fixed-height
line: row count ("N of M rows" while filtered), duration, bytes read, rows
affected, the **capped** badge, the pager, and — at its trailing edge — the
**Masked** badge and whether the result is editable (or why not).

**The view never jumps while a table loads.** Three things used to shift it:
a fresh tab's editor filled the pane and only shrank when the result *arrived*
(it now shrinks when the run starts, sized to the statement); the first run
drew a centred card and then swapped in toolbar + grid + footer (it now draws
the final frame — toolbar, header band, row skeletons, status bar — at the
loaded geometry); and the asynchronous editability probe widened the row-number
column for the selection checkbox and added toolbar buttons that re-wrapped the
strip (the checkbox slot is always reserved; the toolbar is one fixed row whose
rarer verbs live in the **Export ▾ / ⋯** menus; the edit verdict lands in
the status bar). `desktop-db-layout-stability.spec.ts` pins the grid frame and
first row from the loading frame through the probe.

**Memory budget across tabs.** Every query tab keeps its last result, and a
parked connection keeps its tabs. All resident results — across every tab and
open connection — share one budget (`lib/stores/db-result-budget.ts`, about
384 MB estimated; per-device override in `localStorage`
`otto.db.resultBudgetMB`). Past it, the **least recently viewed** results are
released: the rows are dropped, columns and stats are kept, and the tab shows
**"Result released to save memory"** with a **Re-run** button that runs the same
statement, scope and page again. The tab on screen, running tabs and tabs with
un-applied edits are never released; results under 1 MB are not worth it.
An agent reading a released tab (`otto.ui_db_get_result`) gets `released: true`
and no rows, with a note to run the tab again.

### View mode & auto-Vertical

The **Grid · Record · JSON** switch in the results toolbar is a per-tab
choice, and the view a result actually renders in is resolved by
`effectiveViewMode` (`ui/src/lib/stores/database.svelte.ts`) with this
precedence — first match wins:

1. **Your explicit pick for this tab** (the switch, or **⇧⌘V** which cycles
   Grid → Record → JSON → Grid) — stored on the tab, persisted with it, never
   reset by switching tabs or reloading.
2. **The auto-Vertical threshold, per engine** — a result with **more than N
   columns** renders in Record, where N is set per engine in *Settings →
   Appearance → Database Explorer*: **MongoDB on at 10**, **MySQL / PostgreSQL /
   ClickHouse / Redis off** (a wide SQL table is what the grid is for). It never
   overrides a pick made on the tab. The old single threshold (one number for
   every engine) migrates once: a custom value carries to every engine (you
   chose vertical on purpose), `0` stays never, the old default takes the new
   per-engine defaults.
3. **The view remembered for the connection** — the last explicit pick made on
   any tab of that connection (persisted in its `otto_db_view` entry next to its
   main/side pane), so the next tab you open there starts the same way.
4. **The engine default** — **MongoDB → Record**; MySQL, PostgreSQL,
   ClickHouse and Redis → Grid.

The switch's tooltip names the rule in force ("your pick for this tab",
"auto: 12 columns > 10", "remembered for this connection", "engine default").
Once you have picked a view on a tab a dimmed **Auto** chip appears next to the
three modes; it clears **that tab's pick only** (the connection memory stays)
and its tooltip says which view that would restore. The thresholds live in the
browser profile (localStorage key `otto_db_auto_vertical_by_engine`), like the
other Appearance preferences — they are not synced through `PUT /settings`. Dashboard widget mini-grids and the AWS
Athena view mount the same component without a query tab and keep a local
Grid-first switch.

### Record view: nested documents

In Record view a sub-document or array renders as **nested `field: value`
rows** (indented under its parent), **expanded by default** — you read
`meta.brand_id` where it sits instead of clicking into a `{…}` summary. Large
documents stay responsive through a **node budget** (default 400 nodes per
record, breadth-first, arrays in 50-item chunks) rather than the old
"collapse past depth 2 or 20 keys" cutoff: branches that don't fit the budget
render as a one-line summary you can open; **Expand all** (warns first when the
records currently DRAWN are estimated past 20,000 nodes in total — the estimate
is summed over the batch, not per record), **Collapse all** and **Reset** sit in
the view's header. Expansion is **sticky by path across records**: opening
`items.0.meta` in record 1 keeps `items.*.meta` open in every other record on
screen (array indices are normalised, so a pick on the first element applies to
its siblings). The JSON view uses the same plan and the same three buttons. The
expansion state resets when the result's columns change.

### Editing in Record view

**Double-click any value** — top-level or nested — to edit it inline. The editor
is **typed** (ObjectId · Date · number · long · decimal · bool · null · string ·
JSON, pre-selected from the current value; ObjectId = 24 hex, Date parses to
ISO, long/decimal validated) and the edit **parks as a pending change** exactly
like a grid cell (amber row marker, pending-edits bar, **Review & apply**). A
field's right-click menu adds **Set null**, **Delete field ($unset)…**,
**Rename field…**, **Add field here…**, **Copy path** and **Copy value**; the
record's **⋯** menu adds **Add field…**, **Insert document…**, **Copy as JSON**,
**Export…**, **Compare** and **Replace document (JSON)…** (the whole-document
editor). On **MongoDB** the review builds one `updateOne` per touched document
with **dotted paths** — `{"$set": {"items.0.qty": 7}, "$unset": {"legacy": ""},
"$rename": {"old": "new"}}` — so concurrent edits to other fields are left
alone (the old whole-document `replaceOne` is now only the explicit *Replace
document* action). Conflicting parks are refused with a toast (rename a path
then edit the new name; a `$set` under a path being `$unset` replaces the
earlier change). On the **SQL engines** the same double-click produces the
existing `UPDATE … SET col = v` path (top-level column), and an edit *inside* a
JSON column rewrites that whole column value in the same `UPDATE` — no separate
code path. The review modal shows a **diff table** (path · before → after, per
operation) above the editable statement for every change, including
*Replace document* (computed by flattening old vs new).

### Compare two records

Select **exactly two rows** (checkboxes in the grid, or **Compare with…** from
two record ⋯ menus in Record/JSON) and press **Compare** in the **selection bar**
— the grid's path, it appears as soon as rows are selected. The toolbar's
**Compare…** button is the Record/JSON path: it is rendered only outside Grid
and enabled at exactly two. Either opens a side-by-side **diff modal**: one row per
leaf path, classed *same / changed / only-left / only-right*, an "only
differences" toggle (on by default), and **Copy as JSON patch** (`set`/`unset`
operations that turn the left record into the right one). Read-only — it is a
review aid, not an edit path.

### Mongo filter bar

On a MongoDB connection, when the active statement is a single `find(…)`, a
one-line **filter bar** sits above the results: type a `{ field: value }`
object (column chips insert `"col": ` at the caret), choose **Replace** (the
new object becomes the `find` filter) or **AND** (merged into the existing
one), and press **Run** / Enter — the statement is rewritten in the editor and
re-run. It reuses the same `find(` splicer as *Query by value* / *Add to
query*; an unbalanced object is rejected with a toast; the bar hides for
aggregates, multi-statement buffers and scripts.

### Aggregate pipeline builder

**Pipeline…** in the results toolbar (MongoDB only) opens a stage-by-stage
builder: add `$match` / `$project` / `$sort` / `$limit` / `$skip` / `$group` /
`$unwind` / `$lookup` / `$addFields` / `$count` (or a raw stage), reorder or
delete stages, and watch the formatted `db.<collection>.aggregate([...])`
preview update live. **Insert** writes it into the editor; **Run** inserts and
runs. The collection defaults to the one the current result was read from
(else the object selected in the tree, else a text box); the draft is kept per
connection in localStorage so closing the dialog loses nothing.

### Add row (schema-derived insert form)

**Add row** in the results toolbar — and in an **empty** result, where it is the
call to action (MongoDB: **Insert document**) — opens a form with one field per
column of the table. The fields come from the table's **schema**
(`POST …/object`, the same detail the Structure view uses: type, nullability,
default, `auto_increment` / `nextval(…)`, primary key), not from the result's
rows, so an empty table no longer needs a hand-written `INSERT`. Each field is
**Value**, **NULL** (disabled for NOT NULL columns) or **Default** — the column is
left out of the column list, so the engine applies its default or
auto-increment. Fields open as: required (NOT NULL, no default) → Value;
nullable → NULL; defaulted / auto → Default. Generated columns (MySQL
`VIRTUAL`/`STORED GENERATED`, ClickHouse `MATERIALIZED`/`ALIAS`) are locked out.
Numbers are emitted bare (validated), booleans as the engine's literal (`1`/`0`,
`TRUE`/`FALSE`), everything else quoted. **Review INSERT…** builds one
`INSERT INTO … (…) VALUES (…)` (all-default: MySQL `() VALUES ()`, Postgres
`DEFAULT VALUES`; ClickHouse needs one column) and opens the usual review modal;
after it runs the grid re-runs its statement. If the schema can't be loaded the
form falls back to the result's column names (fill-to-include). The schema tree's
**Insert row…** / **Insert document…** opens the table in a new tab and then the
form. Unlike row edits, inserting needs no primary key and no rows — only edit
access and a plain single-table `SELECT` / `find` — so it works on ClickHouse
too. Pure builder: `ui/src/modules/database/insert-form.ts`
(`ui/unit/dbInsertForm.test.ts`).

### Single-document import/export

From a record's **⋯** menu (Record/JSON): **Copy as JSON** copies the
pretty-printed document, **Export…** downloads it as `<collection>-<id>.json`.
The ⋯ menu's **Insert row from JSON…** (and the record menu's **Insert
document…**) opens the document editor in insert mode — paste or type a JSON
object and **Save** builds `db.<collection>.insertOne(<doc>)` (SQL: an
`INSERT INTO … VALUES` from the keys that match result columns) through the
usual review modal. Whole-result import/export (files, streaming) is §10/§10b.

### Client-side filter & sort

Filtering and sorting happen **in the browser** against the loaded rows (no
re-query). Over 20k rows the row search and the **Filter row** boxes apply when
typing pauses (120 ms), not on every key; each column's display text is built
once per result and reused for every key (a JSON column is no longer
re-serialized per row per keystroke). Click a column header to cycle **none → ascending → descending →
none** (type-aware: numeric vs string; nulls sort last). Header right-click adds
**Sort ascending/descending**, **Clear sort**, **Filter by {column}…**, and
**Copy column name**. Sort, the row search, column filters and **un-applied
cell edits** are kept **per query tab** (`grid-tab-state.ts`): switching tabs
no longer carries one tab's sort onto another with the same columns, or
silently discards pending edits — they are back when you return (edits only
onto the same result they were made on). Closing a query tab (×, ⌥⌘W, Close
others / Close all) that still holds un-applied edits asks **"Discard N
changes?"** first. A cell right-click offers **Filter: col = value** /
**Exclude: col ≠ value**, **Expand value**, and **Copy value**. (Column filters
that *re-shape the query* show as chips with a "press Run to apply" hint —
distinct from the client-side row search.)

#### Query by value / Add to query

A cell right-click also offers two actions that rewrite the **active query text**
directly (for **MySQL, ClickHouse and MongoDB** — the engines with a filterable
query language):

- **Query by value: `col` = value** — sets the query's `WHERE` clause (Mongo: the
  `find(…)` filter) to `col = value`, replacing any existing one.
- **Add to query: AND `col` = value** — ANDs `col = value` onto the existing
  `WHERE` (Mongo: merges the key into the filter object). e.g. from
  `… WHERE a = 'x'`, adding `b = 'y'` gives `… WHERE a = 'x' AND b = 'y'`.

Both **write the rebuilt query into the editor _and_ the clipboard** and **never
run it** — you review it and press **Run**. They reuse the same top-level
`WHERE`-splicer as the quick-filter chips (`splitStatement`/`rewriteWhere`),
preserving `ORDER BY`/`LIMIT`/`GROUP BY`/ClickHouse `SETTINGS`·`FORMAT` tails,
parenthesizing an existing `OR` before the `AND`, and `IS NULL` for null cells.
The items are hidden when the active statement can't be safely filtered (a
non-`SELECT`, a multi-statement buffer, or a Mongo aggregate) and for engines
without a query language (Redis). The base for the rewrite is the statement that
PRODUCED the rows on screen (`QueryTab.ran_statement`), not the editor's live
text — the grid always describes what you are looking at. That is also why
editability, the "Copy as INSERT" target and "Export all rows…" no longer
re-derive (and visibly flicker, one `object_detail` probe per keystroke) while
you type the next query.

### Approval-gated inline editing

Editing is **never applied directly.** Otto detects when a result is safely
editable and, if so, lets you **double-click a cell** to edit it (or duplicate /
delete rows). Committing a cell **parks it as a pending change** (the cell shows
the draft with an amber marker) so you can edit **several fields — in one row or
across rows — before anything is prepared**. A bar above the footer counts the
pending changes; **Review & apply** builds **one statement per touched row with
every changed column in a single `SET`** (`$set` for Mongo; several rows become
a multi-statement batch) and opens the "Review SQL" modal — the statement only
runs when you press **Run** there. **Discard** drops the drafts; re-editing a
parked cell back to its stored value un-parks it. After a successful run the
grid **re-runs the active query** so values reflect the database (no optimistic
patching). Drafts are keyed by row position, so a new result of the same tab
and columns (a re-run, the refresh after a partial apply, a page there and
back) **carries them by primary key**: each draft follows its row to its new
position, an open cell editor (inline or in the cell viewer) is parked first,
and only drafts whose row is no longer in the result are dropped, with a
notice (`pending-carry.ts`). A result of another shape still starts clean.

A multi-row review on **MySQL / PostgreSQL** runs as one transaction: the
batch is sent as `BEGIN; …; COMMIT;`, the driver stops at the first failing
statement and the session is closed instead of committed, so **nothing** from
the batch is written. A review you edited to manage its own transaction is sent
as written. **Mongo and Redis** batches have no such transaction: the
statements before the failure stay written. Either way a batch that stops on an
error is **not** reported as applied — the review stays open with the failing
statement and the engine's message, only the drafts whose statements completed
are cleared, and the rest stay pending for a fix and re-run.

A result is editable only when Otto can target a row unambiguously:

- **SQL (MySQL/ClickHouse)** — a **single-table `SELECT`** (no JOIN / GROUP BY /
  DISTINCT / UNION / aggregates) **whose primary-key column(s) are in the
  result.** Composite keys are supported; PK columns are read-only. If the table
  has no primary key, or a PK column is missing from the SELECT, editing is
  disabled with an inline reason. ClickHouse edits generate an `ALTER … UPDATE`
  mutation.
- **MongoDB** — a **single-collection** `find` (or translated `SELECT`) **that
  includes `_id`**; edits build an `updateOne` targeting `_id` whose `$set` /
  `$unset` / `$rename` carry **dotted paths** for nested fields (a cell edit in
  the grid is a top-level `$set`; the Record view reaches any depth — see
  *Editing in Record view*), duplicates an `insertOne`, deletes a
  `deleteMany`. Typed values round-trip as EJSON (`{"$oid"}`, `{"$date"}`,
  `{"$numberDecimal"}`, `{"$numberLong"}` …).
- **Redis** — the result of a single `GET`, `HGETALL`, `HGET`, `LRANGE`,
  `SMEMBERS` or `ZRANGE` is editable: a value edit reviews as
  `SET k "v" KEEPTTL` (the key's TTL is preserved), `HSET k field v`,
  `LSET k i v` or `ZADD k score member`; a row delete as `DEL` / `HDEL` /
  `SREM` / `ZREM`; a hash's **Add field** as `HSET`. Set members can be removed
  but not edited in place, and the list **index** column is read-only. Editing a
  **hash field** or a **zset member** name is a **rename**, so it reviews as two
  commands — `HDEL` + `HSET` (the value is carried over) / `ZREM` + `ZADD` (the
  score is) — and is skipped with a note when the row cap cut the reply between
  the name and its value. Anything else Redis returns (`SCAN`, `KEYS`, `INFO`,
  multi-line scripts) stays read-only.

The review modal is titled for the operation ("Review UPDATE", "Review DELETE",
"Review INSERT (duplicate row)", "Review updateOne", "Review ALTER … UPDATE
(mutation)", …), shows a **diff table** of every change (path · before → after)
above the editable statement, and warns it will run against the connection. On
a **production** connection a **typed confirmation** is required first; a
**Read-only** connection refuses the write outright (see §13).

### Copy & export from the grid

Toolbar actions reflect the **current filtered + sorted view**. **Export ▾** (one
menu; Copy used to be a second dropdown): TSV / CSV / JSON to the clipboard, the
column names, and (for a single-table result) *Open as INSERT statements* in a
new tab, then Download CSV /
JSON (browser downloads of the in-memory rows), **Export all rows…** (the
streaming, uncapped local-file export — §10; flagged when the result is
capped) and **Import file…** (§10b). **⋯**: Aggregate pipeline (Mongo),
Compare two records (Record/JSON), Insert row from JSON (SQL; any result that
can take an insert),
Expand JSON cells (Grid), *Send to running agent…* and *Examine with AI*.
Above 20k rows, copies and downloads are built 5k rows at a time behind a
"Preparing…" toast so the window stays responsive.

### Foreign-key navigation

When a result is a single-table SELECT (the same detection that gates inline
editing), cells in a **foreign-key column** get a right-click **"→ Go to
`<ref_table>`"** action. It opens a new query tab running
`SELECT * FROM <ref_table> WHERE <ref_col> = <value> LIMIT 1` (every column of a
**composite** FK is ANDed using that row's values), so the grid feels relational
instead of flat — the DataGrip/DBeaver staple. It reuses the foreign-key metadata
already fetched for edit-ability (no extra round-trip); a `NULL` foreign-key value
has no navigable target.

### Generate SQL from selected rows

**Copy as INSERT** keeps every column by default. Choose **INSERT without NULLs**
from the row menu, the arrow beside **Copy as INSERT**, or the export menu to
omit SQL NULLs independently for each row. On phones use **Actions** after
selecting rows. Zero, false, empty strings and the text `NULL` stay in the draft.
Omitted columns use database defaults, including when every value is NULL.
Review the generated statements in the new tab before running them.

With one or more rows selected in an editable single-table result, the selection
bar offers **Copy as INSERT** (opens `INSERT INTO <table> (cols) VALUES (…)` for
every selected row in a new tab — **not** run) and **WHERE pk IN (…)** (copies a
primary-key predicate to the clipboard; composite keys become an OR of per-row
ANDs). Both reuse the same identifier/literal escaping as inline edits.

### Safety

Guards that stop a run or an edit from doing something other than what it
looks like. Production connections keep their typed confirmation and Read-only
connections refuse every write (§13) on top of these.

- **Destructive statements ask first, on every connection.** Before **Run** /
  **Run all** sends `DELETE` or `UPDATE` without a `WHERE`, `DROP …`,
  `TRUNCATE …` or `ALTER TABLE … DROP …` (MySQL, PostgreSQL, ClickHouse), a
  confirm names the connection and lists the statements (first line each; the
  first five, then a count). **Cancel** sends nothing. Strings and comments
  never trigger it, and any `WHERE` counts — `WHERE 1=1` included. A connection
  marked Prod skips this prompt because its typed confirmation applies
  instead; a Read-only one refuses the statement on the server. Turn it off per device in the editor's **Query settings**
  gear → *Confirm destructive statements* (turning it off asks once).
  Classifier: `destructive-sql.ts`; gate: `destructive-gate.ts`.
- **Read and edit text stored as bytes.** MySQL `TINYBLOB` through `LONGBLOB`
  and PostgreSQL `BYTEA` values containing printable UTF-8 appear as text in
  the grid. Double-click one to open the viewer. For JSON, switch between
  **Pretty JSON**, **Source** and **Hex**. Pretty printing preserves numeric
  spelling, duplicate keys and escapes. Large or deeply nested values may
  offer only Source and Hex.
  - **Edit** starts from the exact source. Use **JSON** for syntax checks
    (including scalars), **Format JSON** to intentionally reformat, or
    **Text** for plain UTF-8. Empty text stores zero bytes. JSON `null` stores
    the four letters and remains distinct from SQL `NULL`.
  - **Stage change** adds the edit to **Review & apply**. Review the decoded
    before and after values. The SQL compares the original bytes before it
    writes, so a concurrent change can cause the row to no longer match.
    Masked or shortened results, generated columns and keys stay read-only.
- **Other binary cells.** The wire format remains base64 with `binary: true`.
  Values with binary controls or invalid UTF-8 and MySQL `BINARY`, `VARBINARY`
  or `GEOMETRY` retain the read-only byte viewer. **Hex** offers **Copy as hex**
  and **Copy as base64**. Binary cells cannot be edited inline or changed
  with Set NULL / Set empty. Duplicate row, Copy as INSERT and UPDATE / DELETE
  key predicates use MySQL `FROM_BASE64('…')` or PostgreSQL `decode('…', 'base64')`.
  Filter / Exclude / Query by value stay disabled for binary cells.
  MySQL can report `SHOW`, `information_schema` and `->>` results as
  `VARBINARY` with a text collation. These remain text. Redis bulk strings
  in a column containing non-UTF-8 bytes remain base64 and read-only.
- **Numbers read as the database prints them.** Postgres `NUMERIC` keeps its
  scale (`1.10`, never `1.1000` or `1.0E-7`) and `NaN`; `BIT` / `VARBIT` read
  as `0101…`; a float `NaN` / `Infinity` / `-Infinity` is that text, not NULL
  (ClickHouse spells them `nan` / `inf`).
- **"Applied" means a row matched.** After **Review & apply**, every UPDATE /
  DELETE (Mongo `updateOne` / `deleteMany` …) that reports **0** matched rows
  — the row was deleted or its key changed since the result loaded — keeps its
  draft pending and leaves the review open with *did not match any row*;
  drafts whose statements did match are cleared. An UPDATE that changed more
  than one row is applied with a warning (the key may not be unique). MySQL
  counts matched rows (not only changed ones); Mongo reports `matched_count`.
- **A transaction cannot span runs.** Each run executes on its own pooled
  session, and a session that ran `BEGIN` / `START TRANSACTION` / `COMMIT` …
  is closed when the run ends — the server rolls back anything still open. So
  `START TRANSACTION` → (next run) `UPDATE …` → (next run) `ROLLBACK` commits
  the update and the ROLLBACK undoes nothing. Put the whole transaction in one
  **Run all** (⇧⌘↵: `BEGIN; …; COMMIT;` runs on one session), or edit rows and
  use **Review & apply** (multi-row reviews already run as one transaction).
  Otto warns before a run that opens a transaction without closing it, and
  shows a notice above the results after a run of only transaction control or
  one that left a transaction open (MySQL, PostgreSQL; `tx-shape.ts`).
- **Sorting a capped result sorts the loaded rows.** The header sort orders
  the rows in the browser. When the result is capped or paged, the footer chip
  says *sorted N loaded rows*; when the statement is one plain `SELECT` (the
  same ones *Query by value* can rewrite) and is still what the editor holds,
  **Sort on server** re-runs it with `ORDER BY <column> ASC|DESC` replacing any
  existing ORDER BY. 64-bit ids beyond 2^53 sort by their exact digits.
- **Date-time columns say which zone they are shown in.** Otto never converts
  a value; the header's type line adds the zone and its tooltip says why
  (`temporal-zone.ts`): MySQL `TIMESTAMP` and ClickHouse `DateTime` /
  `DateTime64` are shown in the session zone — the connection's **Time zone**
  parameter, **UTC** by default — or, for ClickHouse, the zone named in the
  column type (`DateTime('Europe/Berlin')`); Postgres `TIMESTAMPTZ` is UTC with
  its offset; MySQL `DATETIME` and Postgres `TIMESTAMP` are marked **no zone**
  (wall-clock values, shown as stored).
- **Hide columns per tab.** Header right-click → **Hide column** removes it
  from the grid; **Show all columns (N hidden)** in any header's menu brings
  them back. Kept per query tab and result shape, not saved (a reload shows
  every column). The last visible column cannot be hidden. Copy / export still
  include every column.
- **CSV export has a header by default.** *Export all rows…* defaults to
  **CSV** with a header row; *CSV (no header)* is the other choice. The last
  format used is remembered on the device.

---

## 6. Visual query builder

**Visual** — the **SQL · Visual** switch beside Run in the workbench header —
is the query tab's second editor (`QueryBuilder.svelte`; MySQL, PostgreSQL and
ClickHouse). One tab holds one statement: every change on the canvas rewrites
the tab's text, opening a statement never touches it, and **Run** / **Query
plan** run the generated statement in this tab. The canvas (cards, positions,
joins, clauses) is kept with the tab, survives switching back and forth and a
reload; editing the SQL by hand makes it stale, and the next switch re-reads the
text. ⌘Z / ⇧⌘Z (and Edit ▸ Undo) step through canvas changes when focus is not
in a text field. It builds a full `SELECT` without typing SQL — joins, filters, grouping,
aggregates, having, sort and paging — and shows the exact statement it will
run, live, in the engine's dialect. MongoDB has its own stage builder instead:
**Aggregate pipeline…** in the results toolbar's ⋯ menu (`$match` / `$project`
/ `$sort` / `$limit` / `$skip` / `$group` / `$unwind` / `$lookup` / … — §5).

- **Tables** (left): a database selector, **Filter tables…**, and the list —
  click a table to put it on the canvas (any table from any database). The first
  card is the `FROM` table (badged **FROM**).
- **Canvas** (top): draggable cards — an editable **alias** (every clause that
  referenced the old alias follows a rename), a *select all* checkbox, and one
  row per column with a checkbox (adds/removes it in **Columns**), its type and
  PK/FK badges. **Join** by dragging from one column's dot to a column on
  another card; several edges between the same two cards become one `ON … AND
  …` (composite keys). Each join has a badge — click it to switch **INNER /
  LEFT / RIGHT / FULL OUTER** or remove it. When a card you add has exactly one
  foreign-key partner already on the canvas, the join is drawn for you; other
  FK joins are offered as chips. A card with no path to the `FROM` card is
  flagged and left out of the SQL (so is every clause that names it).
- **Columns**: the ordered output list — plain columns, **aggregates**
  (`COUNT`, `COUNT DISTINCT`, `SUM`, `AVG`, `MIN`, `MAX`, plus `GROUP_CONCAT`
  on MySQL, `STRING_AGG` on PostgreSQL, `uniq` / `groupArray` on ClickHouse;
  `COUNT DISTINCT` is `uniqExact` there) and raw **expressions**, each with an
  output name (`AS`), reorderable; **Distinct**. None ticked = `SELECT *`.
- **Filters** (`WHERE`): conditions in nested **AND / OR** groups. Operators
  follow the column's type — text: `=`, `≠`, contains / does not contain /
  starts with / ends with (wildcards in your text are escaped, so `50%` means
  the characters `50%`), `in` / `not in` (comma list; quote an item that
  contains a comma), `LIKE` (your pattern verbatim), comparisons, `between`;
  numbers and dates: comparisons, `between`, `in`; booleans: is true / is
  false; everything: is NULL / is not NULL. A half-typed row is simply left out
  of the SQL until it's complete.
- **Group by**: columns as chips. Adding the first aggregate groups by the
  other selected columns automatically (visible and editable).
- **Having**: conditions on aggregates (`COUNT(*) > 10`, `SUM(total) >= 1000`).
- **Sort**: output columns or table columns, **Asc / Desc**, **NULLs first /
  last** (native on PostgreSQL and ClickHouse; on MySQL, which has no `NULLS
  FIRST/LAST`, emulated with an `x IS NULL` sort key first).
- **Limit / Offset** (default limit 100).
- **SQL** (right, or below on a narrow window): the live, highlighted statement
  with its dialect. Problems the server would reject are listed above it in
  words — a column selected but neither grouped nor aggregated (with a **Group
  by it** fix), `SELECT *` with `GROUP BY`, a duplicate output name, `SUM` of a
  text column, `OFFSET` without `ORDER BY`. **SQL** shows the same statement in
  the text editor.

**Safety.** The SQL comes from one pure module (`builder/sql-builder.ts`):
identifiers are quoted per dialect (backticks on MySQL/ClickHouse, double
quotes on PostgreSQL, the quote character escaped), and every value you type is
a literal escaped for the dialect (`'` doubled or backslash-escaped, `\` doubled
where the engine treats it as an escape). A value on a numeric column stays bare
only when it parses as a number; anything else — and every value on a text
column — is quoted. The only text passed through verbatim is an **expression**
column, which is raw SQL by design. Unit tests (`unit/dbQueryBuilder.test.ts`)
cover each dialect, including injection attempts.

**Round trip.** Switching to Visual (or right-click a query tab → **Open in Builder**) parses its
`SELECT` back into the builder (cards, joins, columns, filters, group/having,
sort, limit). It reads everything the builder writes plus the common
hand-written subset; anything else — `UNION`, sub-queries, CTEs, functions in
`WHERE`, unqualified names across a join — is refused with the reason shown in
the builder, and nothing on the canvas changes.

---

## 7. ERD / relationship diagram

The **Diagram** tab (`DiagramView.svelte`) is a **read-only** entity-relationship
diagram for the active connection, backed by `POST …/db/schema-graph`:

- A **sidebar table picker** (with **Show all / Show related only / Show none**)
  lets you choose which tables to render; the canvas auto-lays-out the selected
  cards (default ~12 shown) with **PK/FK-marked columns** and **FK relationship
  edges** labeled `from.col → to.col`. Pan and zoom are supported.
- **MySQL, PostgreSQL and ClickHouse** read the whole schema in a few
  set-based catalog queries (`Driver::schema_graph_bulk`: tables, columns and
  PK/FK constraints for the schema at once). Other engines — or a bulk read the
  credentials can't run — fall back to walking the **same lazy schema tree** the
  UI browses (`schema_children` + `object_detail`, concurrency 8). Either way the
  number of tables is **capped**: `max_tables` defaults to **60** and is clamped
  to **1..200** server-side. When the schema has more tables than the cap, the
  graph is flagged **truncated** so the UI can prompt you to pick a subset.
- The built graph is **cached for 120 s** per connection, credentials, schema and
  cap, and concurrent requests (Diagram, DB Assistant schema, enforced
  completion) share **one** build. Edges are still filtered by the caller's
  access on every request. **Refresh schema** clears the cache.
- **Redis** returns an empty graph (its tree has no `db:`-rooted tables) and gets
  **no Diagram tab**. **MongoDB** renders collection cards but **no edges** (no FK
  metadata) and shows a **"no relationships"** hint. Both report
  `relationships:false`.

---

## 8. ClickHouse dashboards & widgets

The **Dashboards** tab (`Dashboards.svelte`) provides Superset-style live
dashboards. Dashboards, widgets, and saved queries are **workspace-scoped** and
**owner-private** (a non-root user sees only their own; root / workspace-Admin
see all — see §13).

- **Create / rename / delete** a dashboard (an editor role is required to mutate).
- **Auto-refresh cadence** per dashboard: **Off / 10s / 30s / 1m / 5m** (default
  Off). Each widget's interval is jittered ±15% to spread load.
- **Add widget** (sheet seeded from the active query tab): a **Title**, a
  **Statement**, a **Visualization** picker, and — for charts — an **X axis** and
  **Y series** column mapping (each defaulting to "(auto)").
- **Edit widget** — the same sheet reopens via the card's edit button / "Edit…"
  menu entry (title, statement, viz, mapping; the connection is fixed at
  creation and shown as a chip on the card). Widget delete asks for
  confirmation. A failed auto-refresh shows an inline "showing last data" pill
  and backs off exponentially instead of toasting per tick.

**Visualization types** (`Chart.svelte`, hand-rolled inline-SVG, no chart
dependency) — the `DbViz` set is **`table` · `number` · `line` · `bar` · `area`
· `pie`**:

| Viz | Renders |
|---|---|
| `number` | a single large value (mapped value cell) with a label |
| `table` | a mini virtualized grid (up to ~200 rows per widget) |
| `line` / `area` | X-axis labels + Y series traces (area fills under the curve) |
| `bar` | grouped vertical bars per X category |
| `pie` | slices with percentages (first numeric column = values) |

A widget's **Refresh** button re-runs its stored statement (uncapped to 5000
rows for rendering). Charts are **sampled to what a tile can show**
(`chart-sample.ts`): bars average into at most 150 buckets, lines and areas keep
each bucket's minimum and maximum (spikes survive), and a pie keeps its 11
largest slices plus **Other**; the legend says how many points were averaged or
sampled. Although the dashboards are framed around ClickHouse
analytics, a widget runs against whatever connection it stores, through the same
guarded execution path as a normal query.

---

## 9. Examine with an agent

Otto can hand a schema, an object's structure, or a query result to a coding
agent for explanation. The affordances:

- **Ask AI** (Query toolbar) — sends the statement (and result context) to an
  agent.
- **Explain with agent** (schema-tree node right-click) — sends the object's
  path/kind.
- **Explain** (Structure view) — sends the DDL / object metadata.

Each spawns a **new Agent session** (`POST …/db/explain-with-agent`,
`crates/otto-server/src/modules.rs`) in the connection's workspace using the
workspace/global default provider. The server seeds the session with a
database-expert prompt that embeds the connection name + engine, your question
(or a default "describe each table/field, relationships, indexing,
normalization, possible issues, then suggest useful queries"), and the
**`content`** the UI already had — so **no extra DB round-trip** is made just to
build the prompt. Requires workspace **Editor**.

### Ask in English (verified NL→SQL)

The Query toolbar's **Ask AI → Write a query from plain English…** opens an input where you describe
what you want in plain language; **Generate** drafts a query and returns it only
**after it has been validated with `EXPLAIN`** against the live schema — never a
hallucinated, unrunnable guess. The server-side loop (`POST …/db/nl-to-sql`):

1. Asks the configured drafter (the agent/LLM) for a candidate, grounding it in a
   compact schema summary.
2. **Rejects any write/DDL before it touches the engine** — this feature is
   **read-only by contract**; a non-read draft is discarded and retried.
3. Validates the candidate with `EXPLAIN` (a read, so it's guard-safe even on a
   Prod/read-only connection) and, on an engine error, feeds that error back to
   the drafter for a **bounded retry** (default 3, max 4 attempts).

On success the panel shows the read-only **SQL**, a collapsible **"Validated with
EXPLAIN"** plan, the attempt count, and any warnings, plus **Insert into editor**
(places the SQL without running) and **Run** (inserts + runs via the normal
path). **No draft ever reaches the editor until it has a valid plan.** It is
**Editor**-gated (validation runs `EXPLAIN` live) and **unavailable for Redis**
(no plan surface). If the server has no drafter wired the panel shows "Ask AI is
not set up on this server"; if the retry loop is exhausted it shows the last
engine error verbatim.

---

## 10. Export

Two export paths, both gated at the same role as running a query (workspace
**Editor**; global connections: `Database:Edit`):

**A. Browser download (`POST …/db/export`).** Re-runs the statement **uncapped**
(or up to an optional row limit) and returns the whole result as a file
attachment the browser downloads — any export format: CSV / TSV (with or
without a header row), JSON, NDJSON (JSONEachRow), and for **ClickHouse over
HTTP** the server-rendered **Parquet, Arrow and ORC** (ClickHouse writes them
with `FORMAT …`; the bytes stream through unchanged). The **Export all rows…**
dialog offers **Save to: My computer** (this download — any editor) or **Otto
host path** (B, root only). The daemon streams the driver output into the response. This
backs **Full Export** (uncapped re-run); the grid's **CSV / JSON** buttons instead
download the already displayed rows without re-running the statement.
The desktop app prepares the downloaded data before opening a
[macOS Save sheet](./multi-window.md#saving-an-export). Cancel returns
to the export dialog. For results too large to hold in memory, use the
host path option below.

**B. Streaming to a local file (`POST …/db/export-to-path`).** For results too
big to pull into the browser. The **Download…** dialog picks a **format**, a
destination directory (via the shared folder picker; the last format + directory
are remembered), and an optional row cap. The daemon **streams** the result
row/chunk-by-chunk so **daemon memory stays bounded** regardless of result
size: the driver fills 64 KiB chunks in memory and hands them over a bounded
channel (8 chunks) to one blocking-pool task that owns the file, so no disk
write runs on a runtime worker and a slow volume makes the driver wait instead
of buffering. The browser-download route (`/db/export`) uses the same bounded
hand-off with the response body as the consumer:

- **MySQL** — the sqlx row cursor (never `fetch_all`).
- **MongoDB** — iterating the `find`/`aggregate` cursor (columns fixed from the
  first document, `_id` first).
- **ClickHouse (HTTP)** — appends an explicit `FORMAT` and splices the server's
  own bytes through. **For a tunnelled ClickHouse this writes *your* local path —
  not a server-side `INTO OUTFILE` on the tunnel host.**
- **ClickHouse (native)** — streams decoded blocks through the selected export
  encoder. HTTP JSON arrays also stream, using the server's JSON array setting.
- **Redis** — uses the bounded buffered result path rather than a row cursor.

**Formats** (`ExportFormat`, `format` field, snake_case on the wire) and the
labels shown in the dialog:

| `format` | Label | Output |
|---|---|---|
| `csv` (default) | CSV | comma-separated, **no header**, RFC-4180 quoting |
| `csv_with_names` | CSV (with header) | CSV with a header row |
| `tsv` | TSV | tab-separated, no header (tab, newline, CR and `\` written as the TabSeparated escapes `\t` `\n` `\r` `\\`; import reads them back) |
| `tsv_with_names` | TSV (with header) | TSV with a header row |
| `json` | JSON (array) | one JSON array of row objects |
| `ndjson` | NDJSON | one JSON object per line |

`local_path` is a path **on the daemon host** (leading `~` expands to the daemon
user's home); an existing directory becomes `<dir>/export.<ext>`, otherwise it's
the full file path (parent created). ClickHouse maps these to native `FORMAT`
names (`CSV`, `CSVWithNames`, `TabSeparated`, `TabSeparatedWithNames`,
`JSONEachRow`); JSON arrays use `JSONEachRow` with
`output_format_json_array_of_rows=1`. A requested row cap is enforced even when
the query already contains its own `LIMIT`.
Only **row-returning reads** are exportable — a write/DDL is rejected, and a
write on a guarded connection is blocked outright (export has no confirmation
path). The response reports `{local_path, rows, bytes, duration_ms}`.

---

## 10b. Import

**Source: My computer** (the default — any editor) uploads the file from the
browser (`POST …/db/import-upload`, the file is the request body). **ClickHouse
over HTTP** streams it straight into `INSERT INTO <table> FORMAT <fmt>` — the
server parses it, so there is no size cap and column types come from the table;
formats: CSV / TSV (first row = header), NDJSON / JSON (JSONEachRow), **Parquet,
Arrow, ORC**. Other engines take the parse + batched-INSERT path below (100 MiB
cap). The same write guard applies: a Prod/read-only connection asks you to type
its name first.

**Source: Otto host path** (root only) imports a **local file on the daemon host** into an
existing SQL table (`POST …/db/import`); ClickHouse over HTTP streams that file
the same way. Launch it from a table node's
right-click **"Import into…"** (prefills the table name) or the results-grid
toolbar **Import file…**. The dialog picks a **format**, a **file** (via the
shared file picker — the extension auto-selects the format), the **target
table**, and a **batch size** (default 500, clamped 1..=5000), then streams the
result.

- **Formats.** `csv` / `tsv` take the **first row as the header** (column names);
  `ndjson` (one JSON object per line) and `json` (an array of objects) carry keys
  per record — columns are the **union of keys** in first-seen order, and a
  missing key becomes `NULL`. In CSV/TSV an **unquoted empty cell is `NULL`**
  (what the export writes for NULL) and a quoted `""` is an empty string; a
  leading UTF-8 BOM is ignored; TSV reads the `\t` `\n` `\r` `\\` escapes.
  JSON numbers too long for a double keep their digits (sent as text, which the
  engine converts to the column's numeric type). For MongoDB, digit strings a
  number would change (`007`, `+972…`, 20-digit ids) stay text.
- **Batched INSERTs.** Rows are parsed and inserted as
  `INSERT INTO <table> (cols) VALUES (…),(…)` of `batch_size` rows each, with
  engine-aware quoting (identifiers and string literals escape `'` **and `\`**
  per dialect — MySQL and ClickHouse honor backslash escapes), so no single
  statement is unbounded and nothing is injection-prone. The file is capped at
  **100 MiB**, and a delimited row whose cell count doesn't match the header is
  **rejected with its row number** (it is never silently padded or clipped).
  The dialog's Cancel button aborts a running import mid-stream.
- **Same write guard.** Every batch runs **through the normal guarded `run`
  path** — there is no parallel guard — so masking applies (history gets **one
  summary row** for the whole import, not one INSERT text per batch) and a
  **Prod/read-only connection refuses the import** until you type the connection
  name (the identical typed-confirmation flow a write query uses); the client
  then retries with `confirm_write`. The dialog streams an `application/x-ndjson`
  line and ends with **"Imported N rows in B batches"** (then re-runs the active
  query / refreshes the table's structure) or the error.
- **Preview and mapping.** For a file from your computer the dialog reads its
  first 64 KiB (`POST …/db/import-preview`) and lists each file column with its
  first values, so a wrong format shows at once. On MySQL/PostgreSQL (and native
  ClickHouse) each column has a table-column select, pre-matched by name
  (case-insensitive), with **Skip**; generated columns cannot be chosen and are
  left out of the import anyway (named in the result). MySQL/PostgreSQL also
  offer **Existing rows: skip** (`ON CONFLICT DO NOTHING` / a no-op
  `ON DUPLICATE KEY UPDATE`). The dialog shows the rows written after each batch.
- **Guard before upload.** A Prod connection asks for its typed name before the
  file is sent (one upload); a Read-only connection disables Import and says why.
- **Role gate.** Workspace **Editor** (global connections: `Database:Edit`), the same as
  running a query / exporting.
- **v1 scope: SQL engines only** (MySQL/ClickHouse). Mongo `insertMany` and Redis
  are explicit follow-ups (see §12).

---

## 11. API / contract reference

`docs/contracts/api.md` is authoritative; `ui/src/lib/api/types.ts` mirrors it.

**Engine access** (`/connections/{id}/db/*`) — reads = `ws viewer`, live-DB
execution/cancel/export = `ws editor` (global connections: `Database:Edit`):

| Method & path | Purpose |
|---|---|
| `POST …/db/test` | connectivity probe (latency + server version) |
| `GET …/db/capabilities` | engine capability flags |
| `GET …/db/schema` | top-level schema tree (roots) |
| `POST …/db/schema/children` | lazy-expand a node (`{node}`; Redis `filter`) |
| `POST …/db/object` | object detail (columns / keys / indexes / DDL / extra; opt-in `approx_row_count`) |
| `POST …/db/schema-graph` | read-only ERD (`{schema, max_tables?}`; default 60, clamp 1..200) |
| `POST …/db/query` | run a statement (`RunQueryReq` incl. `max_rows`, `node`, `query_id`, `timeout_ms`, `mask`, `confirm_write`); also the target of the approval-gated MCP writer `otto.query_db` (`mask:true`, ≤ 200 rows, no time limit, never `confirm_write`) |
| `POST …/db/cancel` | engine-native cancel of an in-flight `query_id` (204) |
| `POST …/db/close` | tear down the connection's server-side state — cancel in-flight queries, close the cached driver pool, drop the SSH tunnel; idempotent (`ws viewer`; fired on tab close) |
| `POST …/db/mcp-query` | read-only query surface for agents over MCP — writes/DDL refused before any driver call, rows capped at 200, masking forced on, no time limit: a query runs until it answers, and is ended on the server when the agent is stopped or gives the call up (`ws viewer`) |
| `POST …/db/completion` | context-aware, index-first completion (`{prefix, suffix?, database?, node?}` → `{items:[…]}` with per-item `score`) |
| `POST …/db/completion/refresh` | drop the cached completion snapshot for the connection (204) — wired to the schema **Refresh** button |
| `GET …/db/history` | recent query history (per-user for non-root); statements are 16 KiB previews (`statement_len` = full length when clipped) |
| `GET …/db/history/{entry}` | one history row with its full statement (opening a clipped row fetches it) |
| `POST …/db/explain-with-agent` | spawn an agent to explain a schema/result |
| `POST …/db/export` | uncapped result as a CSV/JSON browser download |
| `POST …/db/export-to-path` | stream an uncapped result to a local file (selectable format) |
| `POST …/db/query-plan` | normalized EXPLAIN tree (`DbQueryPlan`; MySQL/PG/CH/Mongo; Redis 400) |
| `POST …/db/import` | file → table/collection (SQL batched `INSERT`s / Mongo `insertMany`) |

**Multi-target runs** ("Run on…", §4) — `POST /db/multi-run/plan` (preview:
final statement per run, cluster detection), `POST /db/multi-runs` (start;
`confirm_write` + `plan_hash`), `GET /db/multi-runs[/{rid}]` (status, summary,
per-run detail; the sheet polls `?since=<seq>` and gets only the runs that
changed, merged by index), `GET /db/multi-runs/{rid}/items/{index}` (one run's statement +
result), `POST /db/multi-runs/{rid}/cancel`. Editor on every target connection.

**Saved queries / dashboards / widgets** — workspace-scoped lists under
`/workspaces/{wid}/db/*`, item routes keyed by row id (reads `ws viewer`,
mutations `ws editor`; by-id reads/mutations also require owner / ws-Admin /
root): `…/db/saved-queries`, `…/db/dashboards`, `…/db/widgets`,
`PATCH|DELETE /db/saved-queries/{qid}` (PATCH = rename / update-in-place),
`GET|PATCH|DELETE /db/dashboards/{id}`, `PATCH|DELETE /db/widgets/{id}`, and
`POST /db/widgets/{id}/run`.

**Deleting a connection** removes, in the same transaction as the profile, its
dashboard widgets and its query history, and keeps its saved queries as
connection-less (`connection_id` set to NULL). The saved-query and widget
DELETE routes treat a connection that no longer exists as no connection gate
(the workspace role and owner / ws-Admin / root checks still apply), so a row
left behind by an older build can still be removed; edit and run keep the
connection check.

`RunQueryReq` notes: `query_id` (client-generated cancellation lookup key;
MongoDB uses a separate server-owned execution tag for `killOp` matching);
`timeout_ms` (execution deadline; native cancellation where supported);
`mask` (server-side redaction); `confirm_write` (typed-confirmation
acknowledgement for a guarded connection); `offset` (server-side paging for
auto-limited statements); `cursor?` (EJSON of the last `_id` of the previous
page — **keyset paging**, MongoDB only, see below). A batch response puts the
first statement's result at the top level with the rest in `more_results[]`
(each with a `statement` preview and an `errored` flag); `auto_limited` carries
the applied cap so the UI can page; `next_cursor?` (EJSON of the last `_id`
returned) is present only when the page was keyset-eligible **and** truncated.
`ExportToPathReq` = `{statement, node?, format?, local_path, max_rows?}` →
`ExportToPathResp` = `{local_path, rows, bytes, duration_ms}`.

**Keyset pagination (MongoDB).** A `find` is keyset-eligible when it has no
explicit `.limit()`, no sort (or `{_id: 1}`), and no `_id` key in its filter.
For such a find the driver forces `sort: {_id: 1}` on *every* page and, when a
`cursor` is sent, ANDs "every `_id` after the cursor" onto the filter instead of
`skip`-ping — `{$or: [{_id: {$gt: <cursor>}}, {_id: {$type: [<every BSON type
that sorts after the cursor's>]}}]}`, because `$gt` alone only compares within
one BSON type and a collection mixing string and ObjectId ids would end its walk
at the type change — so **Next** in the footer pager costs the same on page 200
as on page 1 and never repeats or skips a document that moved. **Prev** stays
offset-based (`skip`), as does any non-eligible find (a `cursor` sent with one
is ignored and the request falls back to `offset` silently).

**Type fidelity (MongoDB).** Result cells carry BSON types as EJSON sentinels —
`{"$oid"}`, `{"$date"}`, `{"$numberDecimal"}`, `{"$numberLong": "<digits>"}`
(only when |n| > 2⁵³, smaller integers are plain JSON numbers), `{"$uuid"}`,
`{"$binary": {"base64", "subType"}}`, `{"$timestamp": {"t", "i"}}` — and every
one of them is decoded back on the way in (`decode_ejson`), so an edited
ObjectId / Date / Decimal128 / Long / UUID / Binary / Timestamp round-trips
without loss. The UI renders them as `ObjectId("…")`, `ISODate("…")`,
`NumberLong("…")`, `UUID("…")`, `BinData(n, "…")`, `Timestamp(t, i)`. A
plain integer that fits 32 bits is written as `Int32` (as mongosh and the Node
driver store it), so editing an `Int32` field keeps its type; a larger one is
`Int64`.

---

### Engine error text (tagged trailer lines)

A query failure is still a `502` Problem JSON whose `message` is
`upstream: <text>`. The text is the cleaned engine message followed by optional
**tagged trailer lines**, one per line, which `ui/src/lib/database/error-normalize.ts`
parses (and which read fine as plain text in history rows and MCP results):

| Tag | Engine | Meaning |
|---|---|---|
| `DETAIL:` / `HINT:` | Postgres | the server's detail / hint |
| `SQLSTATE:` | Postgres, MySQL | the SQLSTATE code |
| `POSITION:` | Postgres | 1-based character offset into the statement as sent |
| `ERRNO:` | MySQL | the error number |
| `CODE:` | MongoDB | `<code> <codeName>` |
| `STREAMED_ROWS:` | ClickHouse | rows already streamed when the query failed mid-stream (`unknown` when the body was cut) |
| `SUGGEST:` | MySQL, Postgres, ClickHouse | comma-separated nearest names for an unknown column/table, from the cached completion snapshot |

## 12. Capabilities & limitations

- **Engines**: MySQL, PostgreSQL, Redis, MongoDB, ClickHouse. `ssh`/`custom`
  connection kinds are **not** browsable data sources (an SSH connection is a
  terminal, not a DB).
- **Builder & Diagram** require `joins` (SQL engines). Redis has no Diagram; Mongo's
  Diagram shows cards but no edges.
- **Inline editing** needs an unambiguously addressable row (single-table SELECT
  with an enforced PK and direct, unique, unaliased columns / single-collection find with `_id`). ClickHouse sorting keys do not enforce uniqueness, so row edits/deletes are disabled; Copy as INSERT remains available. **Redis editing** covers the
  result of one `GET` / `HGETALL` / `HGET` / `LRANGE` / `SMEMBERS` / `ZRANGE`
  only (set members: delete, not edit; a hash field / zset member name edit is a
  rename — `HDEL`+`HSET` / `ZREM`+`ZADD`); everything else Redis returns stays
  read-only. A nested edit inside a **SQL JSON column** rewrites the **whole
  column value** in the `UPDATE` (SQL has no dotted `$set`), so concurrent
  edits to other keys of that same column are overwritten — Mongo's dotted
  paths don't have this limitation.
- **Cancellation** is engine-native for MySQL, PostgreSQL (`pg_cancel_backend`),
  ClickHouse (HTTP and native transports) and MongoDB (`$currentOp` comment tag + `killOp`,
  which needs the `inprog` + `killop` privileges — without them the cancel
  degrades to a client-side drop with a daemon-side warning, and full mongosh
  scripts / writes are never tagged). Redis cancel is a client-side drop (the
  `cancel` capability flag labels this in the UI).
- **Agent queries have no time limit** of Otto's own. What ends one: its answer,
  a limit on the server or its user, or its agent (Stop, or the call given up),
  and then Otto ends it on the server too. Not covered:
  - Otto itself is killed. PostgreSQL 14+ notices within 10 s and ClickHouse
    over HTTP at once; a MySQL or MongoDB query runs on until it is done.
  - A MySQL connection through a proxy or balancer that gives the `KILL` to
    another server.
  - Redis cannot interrupt a command; Otto only stops waiting for it.
  - What a fact collector may not read is checked by name. A view over a system
    table is not seen; use a database user without that right.
  - Whether a query uses an index is not checked. The agent is told to prefer a
    small query; a heavy one costs the server what it costs.
- **Pagination**: MongoDB pages forward by keyset (`_id > last`) only for a
  `find` with no explicit limit, no sort other than `{_id: 1}` and no `_id`
  filter; **Prev** and every other engine/statement page by `OFFSET` / `skip`.
- **Result view**: the auto-Vertical column threshold (and the rest of the
  Appearance settings) is stored **per browser profile** (localStorage), not in
  the daemon's `PUT /settings` — it does not follow you across devices, and a
  second browser profile starts at the default (10). Per-tab picks and the
  per-connection memory are localStorage too; closing a connection tab forgets
  its remembered view along with its main/side pane (the tab picks survive).
- **Transactions**: the `transactions` capability is `false` for every engine —
  queries run on pooled connections, so there is no pinned session to hold a
  `BEGIN…COMMIT` open across runs.
- **Streaming export** is native for MySQL/PostgreSQL/Mongo/ClickHouse (both
  transports, including HTTP JSON arrays).
  Redis exports use the bounded result path. Mongo JSON/NDJSON
  exports preserve sparse fields; CSV uses the first document's columns.
- **ClickHouse** batches share an operation-specific session; `SET` and `USE`
  affect subsequent statements in that batch without changing another tab.
  Both transports support selected databases, timeout and native cancellation.
  Grid/export requests choose a structured wire format while preserving query
  settings; arbitrary console output formats are not displayed as raw bytes.
  Map values use key/value pairs so duplicate keys are not discarded. Native
  transport does not decode JSON/Dynamic/Variant types in the bundled native client;
  use HTTP or explicitly select `toJSONString(value)` for unsupported types.
  Native connections accept server-enforced `readonly=1` profiles without
  downgrading them to `readonly=2`. Their active timezone must match the profile
  timezone requested in Otto (UTC by default); a forbidden timezone change still
  fails explicitly. No user query is replayed to negotiate these settings.
- **MongoDB** supports a mongosh-style shorthand, raw JSON command documents,
  **full mongosh scripts** (below), **and**
  a SQL→Mongo translation for a single-base-collection `SELECT` (WHERE / ORDER BY /
  LIMIT / COUNT / GROUP BY / aggregates / INNER & LEFT equi-joins → `$lookup`).
  RIGHT/FULL/CROSS joins, non-equi joins, subqueries, UNION, HAVING, and DISTINCT
  are not translated. A translated `SELECT` counts as a **read** for the
  production / read-only write-guard, like the `.find(…)` spelling it compiles to
  (before 2026-07-27 the guard only knew the Mongo spellings, so every `SELECT`
  on a prod/read-only connection came back `write_blocked` — a 409).
- **`approx_row_count`** (MySQL `information_schema.table_rows`) is an InnoDB
  estimate (can be wildly off) and is opt-in because it costs an extra query.
- **File import** (§10b) covers the SQL engines (MySQL/ClickHouse/PostgreSQL —
  batched `INSERT`s with engine-aware identifier quoting) **and MongoDB**
  (`insertMany` batches; CSV/TSV cells are type-coerced). Redis import is not
  supported. The result is a single terminal NDJSON line `{done, rows, batches}`
  (only `export-to-path` streams progress ticks). The file is buffered before
  parsing (fine for typical imports; the batching already bounds per-statement
  size) — a streaming line-by-line parser for very large files is a follow-up.
- **Ask in English (NL→SQL)** (§9) is **read-only by contract** and
  **unavailable for Redis** (no `EXPLAIN`/plan surface); it requires a drafter
  wired on the server (otherwise the panel says so).

---

## 13. Security & guards

- **Secrets in the Keychain.** A connection profile stores only non-secret params
  in SQLite plus an opaque `secret_ref`; the password/secret lives in the macOS
  Keychain (`otto-keychain`) and is fetched only when resolving a connection.
  Mongo `conn_string` `{secret}` substitution happens at resolve time.
- **Loopback by default.** The daemon listens on `127.0.0.1` and runs on the
  user's machine, so `export-to-path` writes the **daemon host's** real local disk.
- **Read-only means read-only.** A connection marked **Read-only** refuses
  every statement classified as a write/DDL with a `403` tagged
  `read_only_connection:` — **whatever the request carries**: no typed
  confirmation, `confirm_write`, multi-run confirm or import confirm lifts it
  (it used to take the same typed confirmation as production, which made it a
  speed bump). The only way to write is to turn Read-only off in the
  connection's settings. It is checked before any confirmation, in the one
  write-guard every run, edit, import and multi-run goes through
  (`service/read_only_guard.rs`); a multi-run with any write on a Read-only
  target is refused as a whole before anything runs, and its preview says so.
  Redis `KEYS` is a read, so on a Read-only connection it keeps its
  blocking-command confirmation. An approved reviewed change (Database →
  Changes) is the access-governance path and is not a confirmation.
- **Production write guard.** A connection is *guarded* when its
  environment is **Prod** **or** it is explicitly **read-only** (`is_write_guarded`).
  A guarded connection **refuses any statement classified as a write/DDL** unless
  the request carries `confirm_write` (Prod only — see the Read-only rule above). Classification is **conservative — unknown
  is treated as a write** (so a novel/unparseable statement errs toward refusing):
  SQL is a read only if every statement starts with `SELECT/SHOW/DESC/DESCRIBE/
  EXPLAIN/WITH/USE` (`SET` counts as a write); Redis is a read only if every line
  is in a vetted read-command set (`CONFIG`/`CLIENT`/`EVAL` are writes); Mongo is a
  read only for recognizable `find`/`aggregate`/`count`/`distinct` shapes without
  `$out`/`$merge`. A rejected write on a production connection returns a `409` tagged
  `write_blocked:` so the UI prompts for a **typed confirmation** (type the
  connection name). Confirmed
  writes on a guarded connection are **audited** (`db.write_confirmed`). The UI also
  shows danger styling — a red rail / **PROD** badge for production, an amber rail /
  **RO** badge for read-only — and a **Production** / **Read-only** chip in the
  view bar (the full rule in its tooltip).
- **Agent writes (`otto.query_db`) meet the same guard.** The approval-gated MCP
  writer runs through this `…/db/query` path with the agent's credential and never
  sends `confirm_write` (an agent's would not count, S6-304), so a guarded
  connection refuses it. For an agent credential the `write_blocked:` message names
  the setting instead of a typed confirmation — *turn off Read-only* / *set an
  environment other than Production* in the connection's settings, or run the write
  yourself here. On an access-enforced connection the read-only refusal and the
  production `review_required:` refusal name the same settings. See the
  [MCP guide](./mcp-control-plane.md).
- **Multi-target runs ("Run on…") keep the guard per target.** Every run goes
  through the same `…/db/query` path (write-guard, access enforcement, history,
  audit). A multi-run with any write to a Read-only target is refused as a
  whole (`read_only_connection:`); one with a write to a production target is
  refused **as a whole** unless the request carries `confirm_write` — set by
  the UI only after a typed confirmation listing every such target and its
  final statement — and `plan_hash` pins the run to the reviewed preview.
- **`explain:true` can't bypass the gate.** A raw write sent with `explain:true` is
  still blocked (the SQL drivers execute by statement text); only a genuine
  `EXPLAIN`-prefixed statement classifies as a read.
- **Execution role.** Running a query, cancelling, exporting, and **running a
  dashboard widget** all require workspace **Editor** (global connections: `Database:Edit`) —
  a widget runs arbitrary stored SQL, so it can't be triggered by a mere Viewer.
- **Ownership.** Saved queries / dashboards / widgets are owner-private: a
  same-workspace co-member who learns a resource id still can't read/mutate/run it
  unless they are the owner, a workspace **Admin**, or **root**.
- **Automatic read `LIMIT`** (§4) and the **schema-graph table cap** (§7) bound
  accidental full-table scans / fan-out. **Streaming export** (§10) bounds daemon
  memory.
- **Server-side masking.** The `mask` flag redacts cells in the daemon before they
  leave it (raw values never reach the browser).

> Roles and ownership tiers (Viewer < Editor < Admin, per-session isolation,
> impersonation) are documented in **[Multi-user RBAC](../MULTI-USER-RBAC.md)**.

---

## 14. Troubleshooting

- **"connection kind … is not a browsable database"** — the profile is an `ssh` or
  `custom` kind; only MySQL/Redis/MongoDB/ClickHouse are browsable.
- **TLS handshake stalls on a tunnelled managed DB** — the driver preserves the
  real hostname for SNI through the tunnel; for SNI-routed managed ClickHouse make
  sure `tls.server_name` (or the original host) is correct. For Atlas, confirm the
  tunnel is the **SOCKS5** kind (it is, automatically, for `mongodb+srv`).
- **MongoDB tunnel won't connect** — Mongo uses `ssh -D` (SOCKS5), not `-L`; the
  bastion must allow dynamic forwarding. See
  **[SSH connections & SFTP](./connections-ssh-sftp.md)**.
- **A write is rejected with `write_blocked:`** — the connection is Prod or
  read-only; confirm the write (type the connection name) or run it from an
  unguarded profile. Remember the classifier treats *unknown* statements as writes.
- **`SHOW` / `DESCRIBE` returns no `LIMIT`** — by design; the auto-`LIMIT` only
  touches `SELECT`-shaped reads.
- **Inline editing is disabled** — the result isn't uniquely addressable: include
  the table's primary key (or `_id` for Mongo) and use a single-table/-collection
  query (no JOIN/GROUP BY/aggregate).
- **Stop didn't kill the query (Redis)** — Redis has no native per-query cancel;
  the client just drops the request. MySQL/ClickHouse-HTTP issue a real
  `KILL QUERY`, PostgreSQL `pg_cancel_backend`.
- **Cancel didn't stop my Mongo query** — server-side cancel needs the
  connection's user to hold `inprog` (to see the op in `$currentOp`) and
  `killop`; without them Stop only drops the HTTP wait and the daemon logs a
  warning. Full **mongosh scripts** and **writes** are never tagged, so they can
  only be dropped client-side. Grant the privileges (or the `clusterMonitor` +
  `hostManager` roles) and re-run.
- **My result opened in Record, I wanted the grid** — MongoDB defaults to
  Record, and any engine switches to Record past the column threshold
  (*Settings → Appearance → Database Explorer*, default 10; `0` disables it).
  Pick **Grid** on the tab (or ⇧⌘V) — the pick sticks to that tab and is
  remembered for the connection; the **Auto** chip returns to automatic.
- **Export wrote to the wrong machine** — `export-to-path` writes the **daemon
  host's** disk; for a remotely-running daemon the file lands there, not on your
  laptop. Use the browser-download export (CSV/JSON) to pull to the client.
- **Approximate row counts look wrong** — `approx_row_count` is an InnoDB estimate;
  run `SELECT COUNT(*)` for an exact number.

---

## 15. Related docs

- **[SSH connections & SFTP](./connections-ssh-sftp.md)** — set up SSH tunnels /
  bastions / keys (then attach via the profile's `ssh` object), and the SFTP file
  browser over the same SSH auth.
- **[Usage & cost](./usage-and-cost.md)** — token/cost tracking, including agents
  spawned by **Examine with an agent**.
- **[Message brokers](./message-brokers.md)** — the Kafka viewer, which shares the
  SSH-tunnel machinery (`otto-ssh`) with the Database Explorer.
- **[Multi-user RBAC](../MULTI-USER-RBAC.md)** — roles, per-session isolation, and
  the ownership tiers that gate saved queries / dashboards / widgets.
- **API contract**: `docs/contracts/api.md` (DB Explorer engine access + saved
  queries/dashboards/widgets).


### Connection initialization and close

Database driver and SSH tunnel setup use independent initialization slots per configuration. A slow first handshake for one endpoint does not block another endpoint’s cached connection. Concurrent requests for the same configuration share setup. Redis logical databases retain separate connection managers.

Closing a connection retires the generation held by already-started requests, including requests still resolving credentials/tunnels or waiting for native verification. Such requests cannot reopen a pool after close. An explicit later request can reconnect once cleanup completes; requests arriving during close receive a connection-closed error with retry guidance.

Close cleanup owns the retired pools and tunnel leases independently of the HTTP caller. It attempts native cancellation before physical teardown, with separate five-second aggregate budgets for cancellation and driver shutdown. Cleanup then drops only its captured ownership; canceling the close request cannot abandon those resources or cause later cleanup to remove a new generation. Already-issued remote operations retain best-effort cancellation semantics; close is not a remote transaction rollback guarantee. Held tunnel leases remain alive while their owning operation/cancellation finishes.

### Performance behaviour

- **Access checks.** A Run reads the connection row and its access policy once
  and shares them across the access gate, write guard and credential
  resolution. While the query runs, eligibility (revoked access, a switch to
  enforced mode, changed credentials) is re-checked every **2 s** — two indexed
  state reads per tick on a legacy connection. Tree roots, object search and
  diagram edges authorize all their nodes with one load, so a server with
  hundreds of databases no longer costs two state reads per database.
- **Idle handles.** Every five minutes the reaper drops driver handles (MySQL /
  Postgres pools, Mongo / Redis / ClickHouse clients) unused for **30 min**. A
  query still running keeps its own handle until it finishes.
- **Timeouts.** MySQL/Postgres pools wait at most 10 s for a free session and
  then report "connection busy"; Stop cancels on a separate connection, so it
  never queues behind the busy ones. MongoDB defaults server selection and
  connect timeouts to 8 s (15 s through an SSH SOCKS tunnel) and closes sockets
  idle for 5 min, unless the URI sets its own values. Redis connects within
  10 s and waits up to **30 s** for a reply (long blocking commands such as
  `BLPOP` with a longer timeout will time out).
- **Server-side row limits.** MongoDB aggregates get `batchSize` and a trailing
  `$limit` of row-limit + 1 (not after `$out`/`$merge`). Redis replies are cut
  to the row limit before conversion and count against the 32 MB response
  budget. MongoDB results show at most 500 field columns; any further fields
  of a document are gathered in one JSON column named `$other`.
- **Shared Mongo sample.** Tree expand, the Structure tab and field
  completion share one sample per collection (120 s), built once even when many
  requests arrive together.
- **Pooled sessions survive paging.** A MySQL/Postgres read that hits the row
  limit (the default "open table" view and every page after it) returns its
  session to the pool when the daemon added the `LIMIT` itself, so the next Run
  doesn't reconnect. A statement without an injected limit (a batch, a
  `UNION`, `SHOW`, …) that is cut at the limit still closes its session, since
  draining the rest could take minutes. A new MySQL session is set up in one
  round trip. Ad-hoc SQL is not kept in the per-session statement cache.
- **ClickHouse compression.** HTTP requests ask for `zstd`-compressed replies
  (`enable_http_compression=1`). Results and exports still stream, and arrive
  several times faster over a tunnel. A server that doesn't compress answers
  plainly.
- **Schema diagram for MongoDB.** The diagram and the DB Assistant's schema
  context sample only field names and types per collection, 8 collections at a
  time. They no longer read indexes, stats or whole documents.
- **Cache sweeps.** The five-minute reaper also drops expired schema diagrams
  and completion snapshots. Postgres completion reads `pg_catalog` directly,
  so it stays fast on catalogs with thousands of tables.
