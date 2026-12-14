---
id: database
title: Database Explorer
group: Infrastructure
route: database
summary: Browse, query and carefully edit MySQL, PostgreSQL, MongoDB, Redis and ClickHouse databases, with every change reviewed before it runs.
---
## What it's for

Database Explorer is Otto's built-in database client. It lives inside the **Connections** hub: open a database connection there and you get a schema tree, query tabs, a results grid, a visual query builder, a relationship diagram and dashboards. Otto never changes data behind your back. Every edit becomes a statement you read, and production connections ask you to type a confirmation first.

Supported engines: **MySQL**, **PostgreSQL**, **MongoDB**, **Redis** and **ClickHouse**. Connections can go over plaintext, TLS/SSL or an SSH tunnel. Passwords are stored in the macOS Keychain, never in Otto's database.

## Getting started

1. Open **Connections** in the sidebar (`#/database` opens the same page).
2. Choose **New connection → Database…** in the header. On an empty page, **New connection** opens setup directly. To import existing profiles, choose **Import from another tool…** on the empty page or **More actions → Import connections…** in the header.
3. Choose an engine or use **Paste a connection URI** and choose **Continue**. Fill in the connection details and set **Environment**. Expand **More options** for TLS, an SSH tunnel or **Read-only**. With **Read-only**, you must type the connection name to confirm writes.
4. Choose **Test** to check the settings, then **Create connection**. A new database opens in the workbench. Look for **Connected** or a check mark on a phone. To test again, open the connection tab’s **⋯** menu and choose **Test**.
5. In **Tables**, right-click a table and choose **Select Rows**, or choose **Find Rows** for a MongoDB collection. The menu shows the row limit. To run your own query, use the **Query** tab and press ⌘↵.

## Everything it can do

**Workbench layout**
- One tab per open connection. Each tab shows its section path, and a **PROD** or **RO** badge with a red or amber rail when the connection is guarded.
- Views per connection: **Query**, **Builder** (SQL engines only), **Structure**, **Diagram** (not for Redis) and **Dashboards**.
- The sidebar has **Tables**, **Saved** and **History**. Saved queries can be searched, renamed or deleted (the row's **⋯** or right-click), updated in place or saved as new. History has search and **Load more**.
- Group connections into nested sections and drag them between sections.
- **Open beside agents (split)** from a connection's right-click menu docks the explorer next to an agent session.
- The workbench restores itself after a reload: open connections, views, query tabs and the result view of each tab.

**Schema tree**
- Lazy, per engine. SQL engines show database or schema, then tables, then columns. MongoDB shows database, collections, fields. Redis shows database, namespaces, keys.
- Type in the tree's search box to filter objects. The filter button beside it sets the search scope (**this schema** / **all schemas**) and **Show row counts**.
- Double-click a database or schema name to make it the target for queries. You can also choose **Use for queries** beside its name. Check the **In use** label before running a query.
- Right-click a table or collection for more actions. **Send to SQL Editor** or **Send to Editor** lets you review a query before running it. **Insert row…** opens the table and its **Add row** form. For a collection, choose **Insert document…**.
- For a total without browsing individual rows, choose **Count rows** on a table or **Count documents** on a collection. For Redis keys, choose **Get value** or **Check TTL**.
- Depending on the object, the menu also offers **Open structure**, **Explain with agent**, **Copy name**, **Copy qualified name**, **Copy create statement**, **Import into…**, **Duplicate…**, **Rename…** and **Refresh**.
- Check the selected SQL object carefully before using **Truncate Table…**, **Drop Table…** or **Drop View…**.

**Query tabs and running queries**
- Several query tabs per connection. Double-click to rename. Right-click for **Pin tab**, **Rename**, **Close others**, **Close all** and **Open in Builder**. Pinned tabs survive bulk closes and restarts.
- **Run** runs the selection, or the statement under the cursor. **Run all** runs the whole buffer as a batch and shows one result per statement (Result 1…N). The batch stops at the first error and keeps the results so far.
- Autocomplete and syntax highlighting per engine: SQL, Redis commands, or JavaScript-style MongoDB queries.
- **Variables**: `:name`, `{name}` or `{{name}}` placeholders get a value and type (string, number, raw) per tab. Otto asks for any missing value when you run.
- Toolbar: **Run**, **Save**, **Ask AI** (see Agents below), **Format** (⇧⌘F), and **⋯** with **Run on…**, **Query plan (EXPLAIN)** (a plan tree with warnings on costly steps; not for Redis), **Wrap long lines**, **Paste from clipboard history…** (⌥⌘V) and **Keyboard shortcuts**. On the same row: **Active database** and the **Query settings** gear — **Row limit** (100 to 50,000, or All; default 1,000), **Statement timeout…** (MySQL) and **Mask sensitive values** (the daemon redacts emails, tokens and keys before results leave it). A dot on the gear means a setting isn't the default; while masking is on, a **Masked** chip stays visible (click it to turn masking off).
- A bare read without its own `LIMIT` gets the row cap added. When results are capped, a **‹ Prev · Next ›** pager appears. It shows an "unordered" hint when there is no `ORDER BY`.
- **Stop** cancels on the server for MySQL, PostgreSQL, ClickHouse (HTTP and native transports) and MongoDB (subject to operation-inspection and kill privileges). For Redis, Stop closes the operation's connection; it does not issue a server kill command.
- **Processes…** (right-click a MySQL, PostgreSQL, ClickHouse or MongoDB connection) lists what runs on the server now and refreshes on demand. Listing is a read, so it works on a Read-only connection and is not added to history. **Kill** stops a statement (MongoDB: `killOp`); PostgreSQL offers **Cancel** (stop the query, keep the session) and **Terminate** (close the session and roll back its transaction). Every kill asks first and shows the exact statement. It counts as a write: a Read-only connection refuses it, a production one asks for the typed confirmation, and an agent can't give that. PostgreSQL shows **Hidden by PostgreSQL** for other roles' sessions unless the login has `pg_read_all_stats`. On MongoDB, a login without the `inprog` privilege sees only its own operations, and the panel says so.
- MongoDB accepts shell-style queries, JSON commands, a SQL subset (translated to find or aggregate), and full **mongosh scripts**. `db.collection.distinct("field")` runs natively and displays a `value` column. Unsupported shell expressions use the real `mongosh` CLI under the usual write policy; native execution errors are never retried through the shell. Scripts require `mongosh` to be installed.

**Results**
- Three views: **Grid** (virtualized, resizable and reorderable columns), **Vertical** (one record per block, nested documents expanded) and **JSON** (one object per row). **Auto** clears your pick for the tab.
- Default view: Vertical for MongoDB, Grid for everything else. Results wider than a per-engine column count switch to Vertical automatically. Set the count in **Settings → Appearance → Database Explorer**: on at 10 columns for MongoDB, off for the other engines. A view you pick on a tab always wins.
- Use **Filter rows…** above the results. In Grid, **Filter row** adds a filter under each header. Click a header to sort or open **Row detail** to inspect one record. On a phone, both **Filter row** and **Row detail** are in **⋯**.
- Right-click a cell for **Filter** / **Exclude** by value, **Query by value** or **Add to query** (rewrites the query's `WHERE` or MongoDB filter but doesn't run it), **Go to** a foreign-key target, copy or expand the value.
- **Export** (one menu): copy as TSV, CSV, JSON or column names, open rows as INSERT statements, download CSV or JSON, **Export all rows…**, or **Import file…**.
- The **⋯** menu has **Aggregate pipeline…** (MongoDB stage builder), **Compare two records…**, **Insert row from JSON…**, **Expand JSON cells**, **Find in results** (⌘F), **Send to running agent…** and **Examine with AI**.
- Select rows to **Copy as INSERT**, copy a `WHERE pk IN (…)` predicate, **Compare** exactly 2 records side by side, or delete them.
- MongoDB has a filter bar above `find` results, and Redis has a key filter.

**Editing, always reviewed**
- Double-click a BLOB or bytea cell containing UTF-8 text. For JSON, switch between **Pretty JSON** and **Source** to check the original text. **Hex** shows the bytes.
- To change an editable value, choose **Edit** in the text view. In JSON mode you can use **Format JSON**. Choose **Stage change**, then **Review & apply** to inspect the proposed update before running it.
- Double-click a cell to edit it (Vertical view reaches nested fields). Edits wait as pending changes. You can also duplicate, insert or delete rows.
- **Add row** (results toolbar, and in an empty result) opens a form with one field per column of the table, taken from its schema, so an empty table works too. Each field is a value, **NULL** or **Default** (left out so the database fills in its default or auto-increment value). Generated columns are skipped. MongoDB opens **Insert document** (a JSON editor). Adding rows needs edit access and a plain single-table `SELECT` or `find`, but no primary key, so it also works on ClickHouse.
- **Review & apply** builds the statements (`UPDATE`, MongoDB `updateOne` with dotted paths, Redis `SET`/`HSET`/…, ClickHouse `ALTER … UPDATE`) and shows a before-and-after diff. Nothing runs until you press **Run** in the review.
- Editing needs a result Otto can target exactly: a single-table SQL `SELECT` that includes the primary key, a single-collection MongoDB `find` that includes `_id`, or the result of one Redis `GET`, `HGETALL`, `HGET`, `LRANGE`, `SMEMBERS` or `ZRANGE`. The status bar says why when a result isn't editable.

**Visual query builder (Builder view)**
- Add tables to a canvas and drag between columns to join them (INNER, LEFT, RIGHT, FULL OUTER). Single foreign-key joins are drawn for you.
- **Columns**: plain columns, expressions and aggregates: `COUNT`, `COUNT DISTINCT`, `SUM`, `AVG`, `MIN`, `MAX`, plus `GROUP_CONCAT` (MySQL), `STRING_AGG` (PostgreSQL), `uniq` and `groupArray` (ClickHouse). Output names and **Distinct**.
- **Filters** in nested AND / OR groups, with operators that suit the column type. **Group by** fills itself in when you add the first aggregate. **Having** filters on aggregates.
- **Sort** ascending or descending with **NULLs first / last**. MySQL has no native syntax for this, so Otto emulates it. Then **Limit** (default 100) and **Offset**.
- The live SQL shows in the engine's dialect, and problems are explained in words, such as a column that is neither grouped nor aggregated. **Run** stays disabled until they're fixed.
- **Open in editor** copies the SQL to a new query tab. Going the other way, **Open in Builder** on a query tab parses a `SELECT` back into the builder. If the query uses something the builder can't show (UNION, subqueries, CTEs), it says why and leaves the canvas as it was.

**Structure, diagram and dashboards**
- **Structure** shows columns, keys, indexes, foreign keys and the DDL. You can add, edit and drop indexes, including partial ones. **Design** edits a SQL table's columns and generates an `ALTER TABLE` for you to review in a query tab.
- **Diagram** is a read-only relationship diagram with a table picker. MongoDB shows collections without edges.
- **Dashboards**: widgets (table, number, line, bar, area, pie) built from saved statements, with auto-refresh Off, 10s, 30s, 1m or 5m.

**Agents**
- **Ask AI** opens the **DB Assistant** beside the editor. Pick what it should do: **Write a query from plain English…**, **Ask about this database…**, **Explain this query** or **Optimize this query** (both use the selection, else the whole editor). It's a live agent session that reads the database read-only. Pick the agent before the first question. Proposed queries appear with **Insert** and **Run**. **Summarize** downloads the investigation as Markdown.
- **Examine with AI** (results) and **Explain with agent** (schema tree, Structure) hand the current context to an agent.

**Export and import**
- **Export all rows…** streams the full, uncapped result to a folder on the Mac as CSV, TSV (with or without a header), JSON array or NDJSON.
- **Import file…** loads CSV, TSV, JSON or NDJSON into an existing table or collection in batches. It works for the SQL engines and MongoDB, not Redis.

**Reviewed database changes (MySQL, PostgreSQL)**
- **⋯ → Database changes** (MySQL and PostgreSQL, at the end of the view bar) opens a review workflow. Draft a script with its targets, validate it for an executor, and submit it. A different person approves it. The executor then runs the exact approved revision. Every attempt and outcome is audited.

## Keyboard shortcuts

These work while the Query view has focus. The ⌨ button in the query toolbar lists them too. For app-wide keys, see [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts).

| Keys | Action |
|---|---|
| ⌘↵ | Run the selection or the statement under the cursor |
| ⇧⌘↵ | Run all statements as one batch |
| Esc | Cancel the running query |
| ⌘S | Save the query |
| ⇧⌘F | Format the query |
| ⇧⌘V | Cycle the results view: Grid → Vertical → JSON |
| ⇧⌘E | Maximize the editor over the results, and back |
| ⌘B | Hide or show the schema sidebar |
| ⌥⌘T | New query tab |
| ⌥⌘W | Close the query tab |
| ⇧⌥⌘W | Reopen the last closed tab |
| ⌥⌘→ / ⌥⌘← | Next / previous query tab |
| ← → Home End | Move between the Query, Builder, Structure, Diagram and Dashboards views (when the view bar has focus) |
| Arrow keys, PageUp, PageDown, Home, End | Move the cell cursor in the grid |
| ↵ | Edit or open the focused cell |
| ⌘C | Copy the focused cell's value |
| ⇧F10 | Open the menu for the focused cell or tree node |
| ↑ ↓ → ← ↵ | Move through and expand the schema tree |
| ⌘↵ | Save in the cell viewer, document editor and review dialog |

## Tips and limits

- **Production and read-only guard.** On a prod or read-only connection, any statement Otto can't prove is a read counts as a write. Before it runs, you type the connection's name. Imports go through the same check. Confirmed writes are audited.
- **Access.** Connections appear to anyone with the Connections or Database feature. Only the owner (root) creates, imports or configures connections. Running queries, exporting and running widgets need Editor or higher in the workspace. Per-connection access rules can limit which databases and operations each person gets. Choose **Access** in the connection tab’s menu or **Access…** on the Connections list.
- **Ask AI** needs agent access and permission to run queries on this connection.
- There are no multi-query transactions. Each run uses a pooled connection, so a `BEGIN … COMMIT` can't span two runs.
- Redis has no Builder, Diagram, query plan or import. Stop on Redis doesn't cancel on the server.
- Editing a key inside a SQL JSON column rewrites the whole column value. MongoDB edits only touch the fields you changed.
- The auto-Vertical settings, tab picks and pinned tabs are stored in this browser profile. They don't follow you to another device.
- mongosh scripts always count as writes, need `mongosh` on the Mac (`brew install mongosh`), and stop after 30 minutes or 10,000 output lines.
- Reviewed changes don't roll back automatically. If an outcome is uncertain, the target stays locked until someone reconciles it.

## Related

- [Connections](#/walkthroughs/connections)
- [Message Brokers](#/walkthroughs/brokers)
- [Agents](#/walkthroughs/agents)
- [Settings](#/walkthroughs/settings)
- [Keyboard shortcuts](#/walkthroughs/keyboard-shortcuts)
