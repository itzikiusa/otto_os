# Canvas query builder, ER view and DB flow builder — design

Date: 2026-12-08. Design only: no product code, nothing built or run. Otto paths are relative to
/Users/itziklavon/claude_ade-flows (commit fa0179b92). Navicat facts come from
otto-audit-navicat.md Part B (Navicat 17 macOS manual) and, where that was thin, from the
Navicat 18 Windows manual read as text for this design:
https://www.navicat.com/manual/pdf_manual/en/navicat_18/win_manual/navicat_en.pdf (cited as N18 p.N, the manual's own page numbers).
Item numbers like #153 refer to the audit's items; "dbx #116" refers to dbx.md.

---

## 0. What exists today (this is not a greenfield)

| Piece | Where | State |
|---|---|---|
| Visual SQL builder | ui/src/modules/database/QueryBuilder.svelte (2,166 lines), builder/sql-builder.ts (1,166: model, generator, round-trip parser), builder/canvas-model.ts (216: cards/edges ↔ model, FK suggestions) | Works for MySQL/PostgreSQL/ClickHouse (gated by capabilities.joins). A separate Database **view** ("Builder", DatabasePage.svelte:140), not a mode of a query tab. State lives in a module-level Map (QueryBuilder.svelte:16), lost on reload. No zoom, no undo, Run opens a new tab per run (#154). Flat SELECT only: the parser rejects subqueries, UNION, CTEs, function predicates (sql-builder.ts:560-568). Two known silent rewrites: IS NOT TRUE → IS FALSE (#155), ClickHouse FINAL parsed as an alias (#156). |
| ER diagram | DiagramView.svelte (930) + diagram-export.ts | Read-only, 12 tables by default, its own pan/zoom (DiagramView.svelte:410, 546), its own copy of the card geometry ("shared with QueryBuilder so the look matches", :30) — a copy, not shared code. SVG export. |
| Generic pan/zoom/fit + keyboard pan | ui/src/modules/canvas/pointerZoom.ts, panKeys.ts | Already shared by MermaidCanvas and D2Canvas. Pure. |
| Workflows node canvas | ui/src/modules/workflows/editor/EditorCanvas.svelte, autoLayout.ts, canvasViewport.ts, graphHistory.ts, EditorMinimap.svelte, PhoneOutline.svelte | Auto-laid-out top-to-bottom graph, **no free dragging** (autoLayout.ts:1-4), its own zoom/HUD/minimap, typed to WorkflowGraph. Phone shows a read-only outline + full-width inspector sheet. |
| Workflow DB node | db_query (crates/otto-workflows/src/catalog.rs:50; executor crates/otto-server/src/workflow_engine/nodes/db_query.rs) | One static statement, max rows clamped, confirm_write=false — which only refuses writes on prod/read-only connections, so "read-only" is a label, not a guarantee. |
| Scheduling | schedule trigger, cadence interval/daily/weekly/cron/once + IANA timezone (crates/otto-workflows/src/triggers/schedule.rs:6-16) | Exists, with runs, history, human_approval, channel_notify, condition, loop. |
| Saved queries | db_saved_queries (migration 0021), docs/contracts/api.md:1743-1751 | {name, statement, connection_id?}; no builder model. |
| SQL parsing in the daemon | sqlparser 0.63 (crates/otto-dbviewer/Cargo.toml:52), used for classification (sql_class.rs, access.rs) | Available as a test oracle. |
| Explain | POST …/db/query-plan + PlanView.svelte | Exists for the query tab. |
| Prod / read-only marks | Connection.environment 'dev'/'staging'/'prod', read_only (ui/src/lib/api/types/connections.ts:17-32); lib/confirmProd.ts | Exists. |
| ⌘Z routing | ui/src/lib/undoredo.ts | Routes Edit ▸ Undo to the focused surface (CodeMirror, inputs). A canvas needs one more route. |

The reference apps: rustgrid has no builder, ER diagram or flow builder (rustgrid.md:10); dbx has no
query builder (dbx.md:618-622) but has a schema diagram with saved layouts, inferred relations and
DBML/Mermaid export (dbx #112-115). So "like Navicat" is measured against Navicat itself. Otto's builder
is already ahead of Navicat's documented behaviour in one place: SQL → diagram ("Open in Builder");
Navicat documents only builder → SQL, and its SQL pane is read-only (N18 p.143).

---

## 1. Decisions in one table

| Question | Decision |
|---|---|
| Where the builder lives | A **mode of a query tab**: a "SQL · Visual" switch in the tab's toolbar. The "Builder" view leaves the Database ⋯ menu. One tab = one statement, two editors of it. |
| Canvas technology | No canvas library. Builder and ER view share one set of primitives: pointerZoom.ts + panKeys.ts (moved to ui/src/lib/canvas/; already shared by two canvases) and one TableCard component + geometry (replacing today's two copies). The Workflows canvas is **not** reused as a component: it is auto-layout-only with fixed 208 × 56 cards and no free placement, which a join canvas needs. Its HUD, minimap and phone-outline are copied as patterns, not code. |
| Never rewrite a person's SQL | Visual mode edits a statement only when generate(parse(sql)) is **token-equivalent** to it. Otherwise the canvas shows the diagram read-only with one line saying what would change, or (outside the subset) stays text-only naming the construct and line. Only an explicit, undoable "Edit visually (rewrites the SQL)" crosses that line. |
| Subqueries / CTEs / UNION | Stage 2, as Navicat-style **layers** (a nested query is a card; Enter opens its layer with a breadcrumb back). Not in stage 1. |
| Model and generator | One typed model in TypeScript (extends today's BuilderQuery); generation and parsing in the UI, pure and synchronous on every edit. The daemon only ever receives SQL text. Saved queries store the model as opaque JSON (builder_json). The Rust sqlparser is a test oracle. |
| MongoDB / Redis | Mongo stays off the SQL canvas; the existing stage-based AggregateBuilder gets its own later track (#160, #161, #169, #170). Redis: no builder. |
| Phone (390 px) | No canvas. The same model edited as a list form, Run as the primary action. |
| "Flow builder" | DB **node kinds in the existing Workflows editor** plus a two-minute "Schedule…" sheet from a saved query. No second engine, canvas or scheduler, and no "Flow" name (Thread Flows owns it). |
| Writes from a workflow | db_query becomes truly read-only on every connection. Writes only through write node kinds; prod targets need a human_approval upstream on every path; dev/staging need an explicit, recorded allow_write. read_only connections always refuse. |
| ER view | Stays read-only, moves onto the shared primitives, gains search, saved positions, PNG/Mermaid export and "Open in Builder". Editing structure: out, except drawing an FK, which opens the ALTER in a query tab for review (stage 4). |

---

## 2. The visual query builder

### 2.1 Where it lives; SQL and Visual stay one thing

- Each query tab gets `mode: "sql" | "visual"` and an optional `builder: BuilderDoc | null` (model + card positions). Both persist with the tab in the existing workbench persistence (fixes #158).
- Switch to Visual: if the tab's builder doc generated exactly the tab text, show it as is (exact restore, positions kept). Else parse the text under 2.6. An empty tab opens an empty canvas.
- In Visual, every model change regenerates the tab's statement; the SQL is always the tab's real text, nothing lives only in the canvas.
- Switch to SQL: the editor shows that text. Editing it marks the builder doc stale; the next switch to Visual re-parses (2.6).
- Entry points: the switch (one click), "Open in Builder" on the tab menu (kept; now just flips the mode), "Open in Builder" from the ER view (stage 2), "New visual query" in the new-tab menu.
- The builder never opens its own tab. Run (⌘↵) runs the generated statement in this tab and shows rows in this tab's results pane (fixes #154). Explain (⇧⌘E, also in ⋯) uses the existing query-plan path and PlanView.

### 2.2 One calm screen (desktop)

The same vertical structure as SQL mode (editor above results), so nothing jumps when switching:

1. **Toolbar row** (the tab's existing row): SQL · Visual switch, database picker, "+ Table" (searchable picker), issues count (only when non-zero), **Run** (the one primary), ⋯ (Explain, Copy SQL, Save, Save as view… [stage 2], Tidy, Show joins as fields / tables, Clear).
2. **Canvas** (resizable height, persisted): cards, join edges, zoom HUD bottom-right (–, %, +, Fit) in the Workflows HUD style. No permanent object pane: tables come from "+ Table" or by dragging a table from the existing schema sidebar. This drops Navicat's always-on left pane.
3. **Clause panel** under the canvas, one tab row: Columns · Filters (n) · Group (n) · Sort (n) · SQL, with Distinct and Limit as two small controls at the right end of that row. HAVING lives inside Group. The SQL tab is the live, read-only, formatted preview with Copy and the issues list; it is the default tab while the clause tabs are empty.
4. **Results pane**, exactly SQL mode's.

Navicat's three panes and seven clause tabs (N18 p.138) fold into a canvas plus one five-tab row. Counts on tab labels replace an always-visible SQL pane; the SQL is one click away (SQL tab) or one switch away.

Desktop sketch (1280 px):

~~~
┌ Otto ┐┌ Database · shop-prod ▾ ─────────────── orders.sql │ by-region │ + ───────────── ⋯ ┐
│ side ││ [SQL|Visual]  shop ▾   + Table                           ⚠ 1   [ ▶ Run ]   ⋯         │
│ bar  │├──────────────────────────────────────────────────────────────────────────────────┤
│      ││  ┌ orders  o ─────────┐            ┌ customers  c ───────┐                         │
│      ││  │ ☑ id         PK    │●──LEFT───●│ ☑ id          PK    │                         │
│      ││  │ ☐ customer_id  FK  │            │ ☑ name               │      ┌ regions r ──┐   │
│      ││  │ ☑ total            │            │ ☐ region_id   FK    │●────●│ ☐ id    PK  │   │
│      ││  │ ☐ created_at       │            └──────────────────────┘      │ ☑ name      │   │
│      ││  └────────────────────┘                                          └─────────────┘   │
│      ││  Suggested: c.region_id → regions.id  [Join]                    [–] 100% [+] [Fit] │
│      │├─ Columns 4 · Filters 2 · Group 1 · Sort 1 · SQL ──────────── ☐ Distinct  Limit [100]┤
│      ││  AND ▾                                                                          │
│      ││   o.created_at   ≥   [ now() - interval 7 day ]  (expression)              ×       │
│      ││   NOT ( OR  c.name contains [acme]  ·  r.name = [EU] )                       ×       │
│      ││   + Condition   + Group                                                            │
│      │├─ Results · 100 rows · 42 ms ────────────────────────────────────────────────────┤
│      ││  name      region   total                                                         │
└──────┘└──────────────────────────────────────────────────────────────────────────────────┘
~~~

### 2.3 The canvas

- **Cards**: header = table + alias (double-click or F2 renames; uniqueAlias keeps them unique; a self-join is two cards of one table, o and o2), header checkbox = all columns, ⋯ (Use as FROM table #168, Add related table ▸ [FK neighbours both ways], Select all / none, Show selected only, Remove). Body = column rows: checkbox (in SELECT), name, type muted, PK/FK marks, a join handle each side. 12 rows visible, then the card scrolls.
- **Joins**: drag a column's handle onto a column of another card (today's gesture). The edge label is the join type (INNER/LEFT/RIGHT/FULL/CROSS); click it: type, Edit condition…, Remove. "Edit condition" opens the ON tree in a popover (the same editor as Filters) so range joins and constants in ON are editable (#313). USING parses to pairs and is generated back as USING. A type change applies to every edge between the same two cards (#163). FULL is not offered on MySQL (#153).
- **Edge views**: joins drawn field-to-field (default) or table-to-table with one badge — Navicat's Field / Table Relation views (N18 p.140). One setting in ⋯, remembered.
- **FK auto-join**: adding a card with an FK to or from a card already placed joins at once (INNER) with a toast "Joined on c.region_id = r.id · Undo". Ambiguous cases (two FKs to one table) are not auto-joined and appear as "Suggested" chips under the canvas (fkSuggestions exists). Navicat also auto-joins on FKs (N18 p.140).
- **Placement**: new cards take the first free slot using real card heights (#167); "Tidy" lays cards left-to-right by join order (walkCanvas already computes it). Positions persist in the BuilderDoc.
- **Zoom/pan**: pointerZoom (wheel/pinch, ⌘= ⌘– ⌘0 like Navicat N18 p.143, F = fit), drag empty space to pan, arrow keys pan when the surface is focused (panKeys). Off-screen cards are culled past 20 cards (the canvasViewport.ts idea).

### 2.4 Clause tabs

- **Columns**: rows of column / aggregate (fn + column, DISTINCT inside) / expression (verbatim SQL), output name, reorder by drag and ↑/↓, remove. Ticking on the canvas adds a row; unticking removes it. "All fields (*)". The grouping helper stays (suggestGroupBy, "Group by them").
- **Filters**: the WHERE tree — groups with AND/OR and a **NOT** toggle (#317); conditions = column + operator (by value kind) + value(s), or **Expression** (raw predicate, #157). From the canvas: right-click a column ▸ Filter by ▸ operator (Navicat "Add Field To → WHERE", N18 p.141). Typed-value warnings (#165).
- **Group**: GROUP BY chips, and HAVING under them (same tree, aggregate targets).
- **Sort**: column or output item, Asc/Desc, NULLs first/last (MySQL emulation exists), reorder.
- **SQL**: formatted preview, Copy, issues (validate()), "Edit as SQL" (= switch mode).
- Every column picker is one filterable menu built on open (ctxMenu with filter), never per-row native selects (#162).

### 2.5 Layers: subqueries, CTEs, set operations (stage 2)

- A **layer** is one SELECT. The main query is the root layer; a derived table, a CTE and an IN/EXISTS subquery are child layers.
- On the canvas a child layer is a dashed card listing its output columns; Enter opens that layer full-screen with a breadcrumb in the toolbar row ("Main query › t"). The SQL tab gets Navicat's "Show current layer only" (N18 p.143).
- CTEs sit in a thin "WITH" lane at the canvas's left; using one adds a normal card bound to it. Recursive CTEs stay text-only.
- Set operations: the root may be several layers joined by UNION [ALL] / INTERSECT / EXCEPT, shown as a strip above the canvas ("Part 1 · UNION ALL · Part 2 · +"); the union's ORDER BY/LIMIT live in the strip's ⋯.
- Why later: recursion changes every view; stage 1 must first make the flat case faultless.

### 2.6 SQL → diagram: the subset and the no-mangle rule

**Stage 1 round-trip subset** (per dialect): SELECT [DISTINCT] columns, aggregates (dialect list), expressions; FROM one table with alias; INNER/LEFT/RIGHT/FULL/CROSS JOIN with ON (any predicate tree) or USING; WHERE/HAVING with AND/OR/NOT and parentheses, typed predicates or raw expressions; GROUP BY names or ordinals (#166); ORDER BY with NULLS FIRST/LAST; LIMIT/OFFSET (LIMIT m, n on MySQL); quoted identifiers of any content. Stage 2 adds derived tables, non-recursive CTEs, IN/EXISTS subqueries, set operations.

**Outside the subset** (text-only in stage 1): recursive CTEs, LATERAL, PIVOT, QUALIFY, window clauses outside SELECT expressions, ClickHouse FINAL/SAMPLE/ARRAY JOIN/ANY/ASOF/GLOBAL (#156), MySQL index hints, FOR UPDATE and other locking clauses, INTO, non-SELECT statements, several statements, run-time variables the tab substitutes, and **comments** (a regenerated statement cannot keep them).

**The rule** (the anti-mangle guarantee):

1. parse fails → **text-only**: one line in the canvas area, e.g. "This query uses ARRAY JOIN (line 4), which the builder does not draw. It stays as SQL.", with "Edit as SQL" and "Use as a source" (wraps the original verbatim as a derived table q so filters/grouping can be added around it — #316; the inner text is never touched). No partial diagram.
2. parse succeeds → g = generate(parse(sql)); compare token streams of g and sql with a normaliser that ignores only whitespace, keyword case, optional AS, identifier quoting the dialect does not need, and a trailing semicolon. Equal → **editable**, and the text is not touched until the person changes something.
3. parse succeeds, tokens differ → **read-only diagram** with "Editing visually would rewrite this query: 2 changes · Show" (Show = the existing diff component) and one button "Edit visually (rewrites the SQL)", which replaces the text as one undo step.
4. Operator changes are bugs, not normalisation: #155 and #156 are fixed by making the parser reject those forms, and the corpus pins them (3.3).

### 2.7 Dialects

| | MySQL / MariaDB | PostgreSQL | ClickHouse | MongoDB | Redis |
|---|---|---|---|---|---|
| Identifier quote | backtick | double quote (unquoted folds to lower) | emit backtick; accept both | — | — |
| String escapes | backslash and '' | '' only (E'' strings: text-only) | backslash | — | — |
| LIMIT | LIMIT n OFFSET m; parse LIMIT m, n | LIMIT n OFFSET m; parse FETCH FIRST n ROWS ONLY | LIMIT n OFFSET m; LIMIT n BY: text-only | — | — |
| FULL JOIN | not offered (#153) | yes | yes (strictness ALL/ANY: text-only) | — | — |
| NULLS FIRST/LAST | emulated (exists) | native | native | — | — |
| Extra aggregates | GROUP_CONCAT | STRING_AGG | groupArray, uniq | — | — |
| Unquoted name match | case-insensitive (#164) | fold to lower, exact | exact | — | — |
| Builder | yes | yes | yes; a hint about FINAL on Replacing/Collapsing engines (never auto-added) | AggregateBuilder, separate track | none, no Visual switch |

Dialect logic stays in lib/database/sql-dialect.ts (quoteIdent, stringLiteral) plus sql-builder.ts's per-dialect tables. Navicat's builder supports neither ClickHouse nor LIMIT outside five engines (N18 p.138, p.142).

### 2.8 Large schemas

- "+ Table": server-filtered, virtualized (VirtualList), keyboard-first list with schema, kind and row estimate when known. Never loads all columns of all tables.
- Columns and FKs are fetched per card on add (object detail, cached per connection as today).
- "Add related table" lists a card's FK neighbours from DbSchemaGraph both ways, so a 2,000-table schema is walked by relationships, not by scrolling.
- Budget (measured, CB-15): 30 cards × 150 columns, 40 edges: pan/zoom p95 frame ≤ 16 ms, add-card ≤ 100 ms after columns arrive, generate() ≤ 2 ms, < 50 option elements in the clause panel.

### 2.9 Keyboard, accessibility, undo

- Tab order: toolbar → canvas (one stop) → clause tabs → results. In the canvas (roving focus): ←/→ between cards in model order, ↑/↓ between a card's columns, Space toggles a column, Enter on a column starts a **keyboard join** ("Join o.customer_id to…": arrows pick a column on another card, Enter creates, Esc cancels), Delete removes the focused card or edge, F2 renames, Shift+F10 / menu key opens the item's menu, ⌘= ⌘– ⌘0 F zoom/fit, arrows on the bare surface pan. The "Add join…" form stays: every canvas action has a form or menu path.
- Screen readers: role="application" with a live summary ("3 tables, 2 joins, 4 columns selected"); cards are groups labelled by table and alias; changes are announced (announce.svelte): "Left join customers c on o.customer_id = c.id".
- Undo/redo: a bounded stack of BuilderDoc snapshots (byte cap as in graphHistory.ts, coalesced drags and typing) covering every change incl. import and Clear (supersedes #159's single step). ⌘Z/⇧⌘Z route to it when focus is in Visual mode — one more branch in lib/undoredo.ts.
- Reduced motion: no animated edge routing; zoom is instant.

### 2.10 Saved queries

- Save (⌘S) stores {name, statement, connection_id, builder_json}. builder_json is a new **nullable** TEXT column on db_saved_queries (the preceding build ignores it; old rows open by parsing). The contract (docs/contracts/api.md, DB Explorer saved queries) and DbSavedQuery gain `builder?: BuilderDoc | null` together. A saved visual query reopens with its exact canvas (dbx #116).
- statement stays the source of truth: when builder_json's SQL differs from statement (edited elsewhere), builder_json is ignored and the statement is opened under 2.6.

---

## 3. The model

### 3.1 Types (TypeScript; ui/src/modules/database/builder/model.ts, extracted from sql-builder.ts and extended)

~~~ts
export type Dialect = 'mysql' | 'postgres' | 'clickhouse';

export interface ColRef { alias: string; column: string }            // '*' only with COUNT
export interface TableSource { kind: 'table'; alias: string; schema?: string | null; table: string }
export interface QuerySource { kind: 'query'; alias: string; query: Layer }   // stage 2: derived table
export interface CteRef { kind: 'cte'; alias: string; cte: string }          // stage 2
export type Source = TableSource | QuerySource | CteRef;

export type JoinType = 'INNER' | 'LEFT' | 'RIGHT' | 'FULL' | 'CROSS';
export interface JoinSpec {
  type: JoinType;
  source: Source;
  on: CondGroup | null;          // any predicate tree; null for CROSS
  using?: string[] | null;       // written as USING (...): generated back as USING
}

export type SelectItem =
  | { kind: 'column'; id: string; ref: ColRef; as?: string }
  | { kind: 'aggregate'; id: string; fn: AggFn; ref: ColRef | null; distinct?: boolean; as?: string }
  | { kind: 'expr'; id: string; sql: string; as?: string };

export type Operand =
  | { kind: 'col'; ref: ColRef; fn?: AggFn | null }   // fn only in HAVING
  | { kind: 'value'; raw: string }                      // typed by the person; escaped on output
  | { kind: 'values'; raw: string[] }                   // IN lists
  | { kind: 'query'; query: Layer };                    // stage 2: IN / EXISTS

export interface Condition { kind: 'cond'; id: string; left: Operand; op: Op; right?: Operand; right2?: Operand }
export interface RawCondition { kind: 'raw'; id: string; sql: string }          // #157
export interface CondGroup {
  kind: 'group'; id: string; conj: 'AND' | 'OR'; not?: boolean;               // #317
  items: (Condition | RawCondition | CondGroup)[];
}

export type OrderTarget = { kind: 'column'; ref: ColRef } | { kind: 'select'; id: string };
export interface OrderItem { id: string; target: OrderTarget; dir: 'ASC' | 'DESC'; nulls: 'default' | 'first' | 'last' }

/** One SELECT. */
export interface Layer {
  distinct: boolean;
  from: Source | null;
  joins: JoinSpec[];
  select: SelectItem[];
  where: CondGroup;
  groupBy: (ColRef | { kind: 'ordinal'; n: number })[];
  having: CondGroup;
  orderBy: OrderItem[];
  limit: number | null;
  offset: number | null;
}

export type SetOp = 'UNION' | 'UNION ALL' | 'INTERSECT' | 'EXCEPT';
export interface SetOperation {
  kind: 'setop'; parts: Layer[]; ops: SetOp[];          // ops.length === parts.length - 1
  orderBy: OrderItem[]; limit: number | null; offset: number | null;
}

/** The statement: optional CTEs, then one layer or a set operation (stage 2). */
export interface BuilderQuery {
  dialect: Dialect;
  ctes: { name: string; query: Layer }[];
  body: Layer | SetOperation;
  types?: Record<string, string>;   // alias.column → engine type, for value typing; never emitted
}

/** What a tab and a saved query persist. */
export interface BuilderDoc {
  v: 1;
  query: BuilderQuery;
  cards: Record<string, { x: number; y: number }>;     // key: layer path + alias
  view?: { zoom: number; tx: number; ty: number; edges: 'fields' | 'tables' };
  sql: string;                                          // text it generated; ≠ tab text ⇒ stale
}
~~~

Stage 1 ships this file with ctes always [] and body always a Layer, so stage 2 adds behaviour, not a format migration. The canvas view-model (CardTable, CanvasEdge in canvas-model.ts) stays derived from a Layer + positions; walkCanvas/toQuery remain the only bridge.

### 3.2 Where generation lives, and why

In the UI, pure TypeScript, as today: (1) the canvas regenerates on every checkbox and keystroke and must be synchronous — a daemon round trip per edit adds latency and failure modes to a pure function; (2) nothing in the daemon needs the model: runs, saved queries and workflow nodes consume SQL text; (3) the dialect helpers the editor uses already live in the UI (lib/database/sql-dialect.ts); (4) phone and desktop share it with no contract. Cost: the parser stays hand-written, bounded by the 2.6 subset and checked by an oracle (3.3). No Rust model types: builder_json is opaque to Rust, as Canvas Studio's doc_json is (ui/src/lib/canvas/types.ts:3-5).

### 3.3 How it is tested (all tool-decidable)

1. **Golden SQL per engine**: ui/unit/fixtures/builder-golden/<case>.json = {model, mysql, postgres, clickhouse} (an expected string or "unsupported: reason"). Every operator, aggregate, join type, USING, NOT, raw condition, ordinal, NULLS, LIMIT form, quoting case. Compared byte-for-byte; files are edited by hand (no --update), so a change is reviewed.
2. **Round trip**: for each golden, parse(generate(m)) deep-equals normalize(m) (ids and layout stripped).
3. **Property test, no new dependency**: a seeded generator (mulberry32; seed printed on failure) builds 2,000 models per dialect per run from the type grammar, with fuzzed identifiers (spaces, all three quote kinds, backslashes, unicode, reserved words, leading digits) and fuzzed literals; asserts the round trip and that no token of the output is an unbalanced quote.
4. **Never-rewrite corpus**: ui/unit/fixtures/builder-handwritten/*.sql — 100+ in-subset and 50+ out-of-subset statements (incl. #155/#156, comments, FINAL, USING, ordinals); asserts each is classified editable / read-only-with-diff / text-only as recorded, and that opening an editable one changes no token.
5. **Oracle**: a crates/otto-dbviewer test parses every golden string with sqlparser's MySqlDialect / PostgreSqlDialect / ClickHouseDialect; a parse error fails. No server needed.
6. **Live engines**: mysql_e2e.rs / postgres_e2e.rs / clickhouse_e2e.rs run EXPLAIN on each golden against a fixture schema.
7. **Forced-failure proof**: each regression test (#153, #155, #156, #163) is shown failing on the old code before the fix.

---

## 4. The flow builder (DB automation in Workflows)

### 4.1 What it means

Navicat Automation is a **linear list** of saved jobs (Query, Backup, Data Masking, Data Transfer, Data Synchronization, Data Generation, Data Dictionary, Aggregation Pipeline, BI, Model, Import, Export, Mongo dump/import/export, MapReduce) run in order, with "Continue on error", e-mail on success/failure with exported files attached, an OS-scheduler schedule, an optional history tab and a command-line runner (N18 p.319-321; attachments: https://help.navicat.com/hc/en-us/articles/218302867-How-can-I-add-files-to-the-batch-job-schedule-as-attachment-). It has no node graph.

Otto already has a stronger engine (Workflows: graph, conditions, loops, approval, schedule trigger with timezone, run history, notifications). So the flow builder is:

- **DB node kinds** in the existing Workflows catalog and editor.
- A **"Schedule…" sheet** from a saved query or the query tab ⋯: steps list (saved queries / exports, reorderable), continue on error, notify channel, cadence. It writes an ordinary workflow — schedule trigger → DB nodes in order → channel_notify — that opens in the Workflows editor for anything more (#331). Navicat's two-minute batch job, without teaching anyone a graph.

### 4.2 Node kinds

| Kind | Status | Params | Output | Effect |
|---|---|---|---|---|
| db_query | exists; hardened | connection_id, statement, saved_query_id? (provenance), max_rows, binds? | {columns, rows, rows_returned, truncated} | read |
| db_export | new (stage 3) | connection_id, statement or table, format (csv/tsv/json/ndjson; parquet/arrow/orc on ClickHouse), path template ({date}, {run_id}) under the workflow's output folder, text options (#326) or export_profile_id (#328) | {path, rows, bytes, format} | local file |
| channel_notify | exists; extended | + attach: a path from a previous step | as today | outward (confirmed at save, as today) |
| db_execute | new (stage 3) | connection_id, statement or script, use_transaction, continue_on_error, allow_write, binds? | {statements, rows_affected, failed_at?} | write |
| db_import | new (stage 4) | connection_id, file (input or a step's path), target table or create, mapping (#324/#325), append or truncate+append | {rows, skipped, errors[]} | write |
| db_transfer | new (stage 4) | source connection + statement/table, target connection + table, create_if_missing, batch_size, truncate_first | {rows, batches, checksum?} | write (target) |
| db_compare | new (stage 4) | structure or data; source, target, objects, key | {differences, counts, script_path} — never applies | read |

Inputs come from the run context like other nodes ({{input.x}}, {{steps.<id>.field}}). Run values are **never** spliced into SQL text: db_query/db_execute take binds {name: expression} sent as driver bind parameters (stage 3); a {{…}} inside a statement fails validation.

Saved queries are copied into the node (the statement is pinned, saved_query_id kept as provenance); the inspector shows "Saved query changed since · Update" instead of silently following edits. Each kind gets an inspector like inspector/DbQuery.svelte: connection picker with env badge, statement with "Pick saved query" and "Open in DB Explorer", and a Test button (read path or dry run). Cards show connection + env badge (the prod outward mark exists, EditorCanvas.svelte:47).

### 4.3 Safety

- **Read-only, really**: db_query runs only statements the write gate classifies as reads (sql_class + access::read_is_provable) on **every** connection. A write fails validation at save: "Use a Write SQL step".
- **Writes are other kinds** (db_execute, db_import, db_transfer), checked at save (validation.rs) and at run:
  - read_only connection → refused, always;
  - prod → a human_approval must precede the write on every path from every trigger (graph check); the approval shows destination, statement preview and estimated rows (confirmProd shape);
  - dev/staging → unattended only with allow_write set through a confirm sheet naming the connection and environment; who and when are stored on the node and shown on the card.
  - Each executed write statement is recorded in Database Changes with the workflow run as actor.
- **Dry run**: the workflow's "Test run" runs write nodes dry: MySQL/PostgreSQL inside a transaction that is rolled back, reporting rows affected; ClickHouse/MongoDB cannot roll back, so they report EXPLAIN/estimates and the card says so.
- **Secrets**: unattended runs use the Keychain-backed connection; one that needs a prompted password fails with "needs a saved password" (Navicat has the same rule, N18 p.321).
- **Bounds**: db_query keeps its row clamp; db_export and db_transfer stream with bounded memory (export.rs).

### 4.4 Existing vs new

Existing: graph editor, schedule trigger, run history and pages, human_approval, condition, loop, channel_notify, db_query, side-effect marks, phone outline + inspector, Database Changes. New: db_query hardening + binds, db_export, notify attachments, db_execute, dry run, the Schedule… sheet, export profiles; then db_import, db_transfer, db_compare.

---

## 5. ER / model view

- Stays the read-only "Diagram" view of the Database page.
- Moves onto the shared primitives (TableCard, pointerZoom/panKeys), deleting its own zoom and geometry copy.
- Layout: its column layout stays the default; dragged positions are saved per connection + schema (dbx #112); "Reset layout" in ⋯.
- Search: a find field (⌘F while focused) pans to and highlights a table; others dim.
- Export: SVG (exists), PNG (rasterised SVG, #320), "Copy as Mermaid erDiagram" (dbx #113), DDL of shown tables (#320) — all in ⋯.
- Bridges: edge menu "Copy JOIN" / "Open in Builder"; multi-select cards ▸ "Open in Builder" (dbx #115) — seeds a new visual query tab.
- Inferred relationships (dbx #114): dashed x_id → x/xs.id edges with matching types, off by default; the builder's suggestions use the same function.
- Structure editing: out. Stage-4 exception: drawing an FK opens ALTER TABLE … ADD CONSTRAINT, generated by the existing table designer, in a query tab for review (#319). The diagram never executes anything.

---

## 6. Approaches considered

**A. Evolve Otto's builder in place: UI-side model, shared primitives (picked).** Keep sql-builder.ts/canvas-model.ts, extend the model, move it into the query tab, share card and zoom code with the ER view; a hand-written parser held to a small subset with a strict no-rewrite rule and an oracle. + Reuses ~3,500 working lines and their tests; synchronous; no contract churn beyond one nullable column; fewer lines overall (removes the separate view, the module cache, one duplicated geometry and one zoom implementation). − Parser stays hand-written; layers are real work.

**B. Daemon-side model on sqlparser-rs.** + An industrial parser with wide coverage. − Every canvas edit becomes a request; sqlparser's printer normalises formatting, so the token-diff layer is needed anyway; model types in Rust and TS; weaker phone/offline story. Its strength is kept as the test oracle.

**C. Generalise the Workflows canvas and host the join canvas on it.** + One canvas. − It is deliberately auto-layout, top-to-bottom, fixed-size cards, no free placement (autoLayout.ts:1-4); a join canvas needs free placement, tall scrolling cards and column ports. It would complicate the Workflows editor for no Workflows gain. Rejected; the shared layer is the smaller primitive set Mermaid and D2 already share.

Also rejected: a JS SQL parser library (e.g. node-sql-parser) — large new dependency against the UI bundle budget gate, uneven ClickHouse support, and it would still need the token-equivalence layer.

## 7. Non-goals

- Navicat's Model workspace (logical/physical models, forward/reverse engineering, model compare, data dictionary).
- Visual INSERT/UPDATE/DELETE (Navicat's builder is SELECT-only too, N18 p.138).
- A Redis builder; MongoDB on the SQL canvas.
- A second scheduler or engine, a "batch job" object separate from workflows, SMTP e-mail (Otto notifies through its channels).
- Backup/restore, data masking, data generation, BI.
- Cross-engine transfer in stage 4 (same engine first).

## 8. Anti-goals (failure even if it works)

- The builder changes a token of a hand-written query the person did not ask to change — a dropped comment, FINAL, IS NOT TRUE.
- A five-pane screen: object list + canvas + clause tabs + SQL pane + results all visible at once.
- A canvas library, or a third copy of zoom/pan/card geometry.
- Run opening a tab per click; builder work lost on reload.
- A canvas that is the only path to an action (no keyboard, no form).
- A workflow writing to a database it was labelled as only reading; an unattended prod write.
- Run values spliced into SQL text.
- A shrunken canvas on a phone.
- Navicat parity reached by adding controls to the default screen instead of menus.

## 9. Risks

| Risk | Mitigation |
|---|---|
| The equivalence check is so strict that most real queries open read-only | Measure on the handwritten corpus and on a sandboxed copy of the owner's real query history ("verify on real data"); target ≥ 80 % of in-subset statements editable; loosen only the normaliser, never operator mapping. |
| Moving the builder into the tab breaks tab restore | BuilderDoc optional; tabs without it behave exactly as today; e2e restoring old snapshots. |
| Layers bloat the UI | One screen per layer with a breadcrumb, never nested canvases; stage 2 gated on stage-1 metrics. |
| Write nodes add risk | Checks at save and run, approval graph check, dry run, Database Changes record, read_only always wins; security-review lens before merge. |
| Canvas speed with wide tables | Fixed row height, card scroll, culling; perf test on the 30 × 150 fixture. |
| UI bundle budget gate | Visual mode stays lazy (LazyMount); a shared TableCard shrinks DiagramView. |
| Oracle disagrees with real engines | Live EXPLAIN suites are the final word; the oracle is the fast pre-check. |

## 10. Calls made without the owner

1. Visual is a **mode of the query tab**; the separate Builder view goes (Open in Builder still works).
2. **Never rewrite** without an explicit, undoable click; comments make a statement read-only in the builder.
3. Subqueries/CTEs/UNION are **stage 2 layers**.
4. The model stays **in the UI**; the daemon gets SQL text; builder_json is opaque.
5. **No component shared with the Workflows canvas**; shared = pointerZoom/panKeys + TableCard.
6. **Phone: editable list form**, no canvas.
7. **Mongo pipeline builder** is a separate later track on AggregateBuilder; Redis gets none.
8. "Flow builder" = **Workflows DB nodes + Schedule… sheet**; the word "flow" is not used for it.
9. db_query becomes **strictly read-only on every connection** — a behaviour change for any workflow that writes through it today (validation says so when it is opened).
10. Prod writes from workflows **require human_approval upstream**; dev/staging need recorded allow_write.
11. Saved queries are **copied** into workflow nodes, with an "changed since · Update" hint rather than live linking.
12. No new dependencies (canvas, SQL parser or property-test libraries).

---

## 11. Phone (390 px)

~~~
┌───────────────────────────────┐
│ ‹ orders.sql      SQL|Visual ⋯│
├───────────────────────────────┤
│ TABLES                      + │
│  orders o · 2 of 12 columns  ›│
│  customers c · LEFT · 1 col  ›│
│    on o.customer_id = c.id    │
│  Suggested: regions r   Join  │
│ COLUMNS (3)                  ›│
│ FILTERS (2)                  ›│
│ GROUP (0)                    ›│
│ SORT (1)                     ›│
│ Limit 100 · Distinct off     ›│
│ ───────────────────────────── │
│ SELECT o.id, c.name, …   Copy │
├───────────────────────────────┤
│           [ ▶ Run ]           │
└───────────────────────────────┘
~~~

Each row opens a full-width sheet (the Workflows phone pattern, PhoneOutline.svelte): a table sheet (column checkboxes, alias), a join sheet (type, pairs, Edit condition), and the desktop clause components in one column. Results open as the tab's results view. Read-only / text-only statements show the desktop's one-line message. Workflows on phone keep their outline + inspector pattern; DB node inspectors are single-column forms; write approvals work from the phone (phone-workflows-approval.spec.ts exists).

---

## 12. Stages, work items, sizes, verification

Sizes: S ≤ 1 day, M 2-4 days, L 1-2 weeks (one agent). CB-n ids are for the improvements inventory; "≈ #n" names the audit item it absorbs.

### Stage 1 — Visual query, done right (shippable alone)

Scope: flat-SELECT builder as a query-tab mode; Navicat-level joins and filters; never-rewrite; undo; keyboard; persistence; saved visual queries; run/explain in place; phone list form; shared primitives with the ER view.

| Id | Item | Size | Verification (tools) |
|---|---|---|---|
| CB-1 | Extract model.ts with the 3.1 types (stage-1 subset); no behaviour change | M | ui/unit/dbQueryBuilder.test.ts and dbBuilderCanvas.test.ts pass unchanged; tsc |
| CB-2 | Golden corpus, round trip, seeded property test, never-rewrite corpus (3.3 #1-4) | M | The tests; seed printed; forced-failure on #155/#156 with the old parser |
| CB-3 | sqlparser oracle over the goldens; EXPLAIN of goldens in the mysql/postgres/clickhouse e2e suites | S | cargo test -p otto-dbviewer; the three *_e2e.rs suites |
| CB-4 | Parser fixes: reject IS NOT TRUE/FALSE (≈#155) and ClickHouse FINAL/ANY/ASOF/GLOBAL (≈#156); ordinals (≈#166); case-insensitive unquoted match (≈#164) | S | Golden + handwritten cases |
| CB-5 | Joins: ON as CondGroup (≈#313), CROSS + USING (≈#314), composite type change (≈#163), no FULL on MySQL (≈#153), Use as FROM (≈#168) | M | Goldens per dialect; walkCanvas unit; e2e edge menu on a MySQL mock has no FULL |
| CB-6 | Filters: raw condition (≈#157), NOT groups (≈#317), operand model, typed-value warnings (≈#165) | M | Goldens; validate() unit cases |
| CB-7 | No-mangle open: normaliser, editable / read-only + diff / text-only naming construct + line; "Edit visually (rewrites)"; "Use as a source" (≈#316) | M | Corpus classification test; e2e: a commented query shows the banner and its text is byte-identical |
| CB-8 | Builder as a tab mode: switch, BuilderDoc on the tab, stale detection; remove the Builder view and module cache; survives reload (≈#158) | L | e2e: build, reload → same SQL and positions; 10 mode switches change no text; old snapshots restore |
| CB-9 | Shared primitives: move pointerZoom.ts/panKeys.ts to ui/src/lib/canvas/; TableCard.svelte + geometry used by builder and DiagramView; zoom HUD + shortcuts; placement fix (≈#167) | M | Mermaid/D2 tests still pass; unit: 8 slots never overlap; PR shows net line count of DiagramView + QueryBuilder down; light/dark screenshots |
| CB-10 | Calm screen: five clause tabs, Distinct/Limit on the tab row, one primary Run, rest in ⋯; one filterable column picker (≈#162) | M | e2e: ≤ 5 controls in the toolbar row; < 50 option elements on a 3 × 150-column mock; axe clean; screenshots at 1024/1440, light/dark |
| CB-11 | Canvas keyboard + a11y: roving focus, keyboard join, Delete/F2/Shift+F10, announcements | M | Keyboard-only e2e builds a 2-table LEFT join + filter; axe; VoiceOver smoke noted in the PR |
| CB-12 | Undo/redo stack + ⌘Z routing in lib/undoredo.ts (≈#159) | S | Unit: 200 edits then 200 undos = first doc; e2e: Clear, ⌘Z restores the SQL |
| CB-13 | Run and Explain in place (≈#154) | S | e2e: two Runs leave the tab count unchanged; Explain opens PlanView |
| CB-14 | FK auto-join on add, suggestions for ambiguous FKs, "Add related table" | M | Unit: two FKs to one table → no auto-join; e2e: orders then customers → one INNER join |
| CB-15 | Large schemas: server-filtered virtual "+ Table", lazy columns, card row cap, "Show selected only", culling > 20 cards | M | Playwright trace on a 2,000-table / 30 × 150 mock: p95 frame ≤ 16 ms panning; add-card ≤ 100 ms |
| CB-16 | Saved visual queries: builder_json nullable column + contract + UI type, exact restore, statement wins on mismatch | M | otto-state migration compat test; repo CRUD; e2e save → reopen → same canvas; contract + types in one PR |
| CB-17 | Phone list form (section 11) | M | Phone e2e at 390 px: two tables, join, filter, Run; no horizontal scroll; screenshot |

Stage 1 exit: ≥ 80 % of in-subset handwritten statements open editable, 100 % of out-of-subset open text-only with unchanged text; all goldens pass the oracle and the live EXPLAIN suites; frame budget met; scripts/check.sh green.

### Stage 2 — Layers and the ER bridge

| Id | Item | Size | Verification |
|---|---|---|---|
| CB-18 | Derived tables as layers, breadcrumb, "Show current layer only" (≈#315) | L | Goldens + nested round trip; e2e enter/leave a layer |
| CB-19 | Non-recursive CTEs (WITH lane) | M | Goldens; oracle; live EXPLAIN |
| CB-20 | IN / EXISTS subquery operands | M | Goldens; round trip |
| CB-21 | Set-operation strip (UNION [ALL] / INTERSECT / EXCEPT) | M | Goldens per dialect; validate() warns for INTERSECT/EXCEPT on MySQL before 8.0.31 |
| CB-22 | Save as view… → CREATE VIEW in a query tab for review (≈#318) | S | e2e asserts the opened text |
| CB-23 | ER on shared primitives: search, saved positions (dbx #112), PNG/Mermaid/DDL export (≈#320, dbx #113) | M | Mermaid unit; e2e search pans to the table; downloads asserted |
| CB-24 | ER → Builder: Copy JOIN, Open in Builder from edge or selection (dbx #115) | S | e2e: builder opens with two cards and one join |
| CB-25 | Inferred relationships shared by ER and builder suggestions (dbx #114) | S | Unit on inference (type match required) |

### Stage 3 — DB steps in Workflows (read side + guarded writes)

| Id | Item | Size | Verification |
|---|---|---|---|
| CB-26 | db_query strictly read-only on every connection (validation + run) | S | Validation unit; server test: UPDATE on a dev connection refused |
| CB-27 | Bind parameters for db_query/db_execute; {{…}} in statement text invalid | M | Rust test per engine: a value with quotes arrives as a bind |
| CB-28 | db_export node (≈#329) + channel_notify attachment | M | crates/otto-server/tests/wf_lifecycle.rs: db_export → log; file exists; output passes validate_node_output |
| CB-29 | db_execute with the 4.3 rules (≈#330) and Database Changes records | M | Validation unit: prod write without approval on any path invalid; read_only refuses; dev needs allow_write |
| CB-30 | Dry run for write nodes | M | mysql/postgres e2e: dry run leaves counts unchanged and reports rows affected |
| CB-31 | "Schedule…" sheet writing a normal workflow (≈#331) | M | Unit: sheet state → graph JSON passes otto-workflows validation; e2e: created workflow visible with its schedule |
| CB-32 | Inspectors + cards for the DB kinds | M | workflowInspector unit; desktop e2e and phone inspector sheet |
| CB-33 | Named export profiles used by db_export (≈#328) | M | otto-state repo test; e2e save → run profile |

### Stage 4 — Move data between connections

| Id | Item | Size | Verification |
|---|---|---|---|
| CB-34 | db_import + mapping / create table (≈#324, #325) | L | Mapping unit; e2e renamed-header fixture |
| CB-35 | db_transfer, same engine, streamed (≈#323) | L | MySQL→MySQL, PG→PG: equal counts + checksum; flat memory at 1 M rows |
| CB-36 | db_compare structure with a script, never applied (≈#321) | L | Schema-pair → DDL table test; apply in scratch DB, re-diff empty |
| CB-37 | db_compare data by key (≈#322) | L | Merge classifier unit incl. NULL keys; 1 M rows/side memory test |
| CB-38 | ER: draw FK → ALTER in a query tab for review (≈#319) | M | DDL unit per engine; e2e opened text |

### Separate later track — MongoDB pipeline builder

CB-39: AggregateBuilder gets collections and field chips from the schema (≈#160), stays open on per-stage runs with input/output preview (≈#161; Navicat's Input/Output Preview, audit B1), keeps drafts per collection (≈#169), and starts from the editor's pipeline (≈#170). M each; verification as in those audit items.

---

## 13. Navicat facts added beyond the audit (N18)

- The builder is for "creating and editing queries, views, and materialized views"; MySQL, Oracle, PostgreSQL, SQLite, SQL Server, MariaDB, Snowflake only — no ClickHouse (p.138).
- FROM tab menu: insert identifier/expression/subquery, brackets, "Clear and Convert to USING Clause" / "… to ON Clause", group/ungroup (p.141).
- Table Relation vs Field Relation views; joins start INNER; FK joins automatic (p.140).
- WHERE/HAVING: Toggle Negator, Insert Custom, brackets, group/ungroup (p.141-142).
- LIMIT tab only for MySQL, PostgreSQL, SQLite, MariaDB, Snowflake (p.142).
- Subquery layers with "(Main Query)"; "Show Current Layer Only"; the SQL pane is read-only (p.143).
- Builder zoom Ctrl = / – / 0 (p.143, p.380).
- Explain: a visual plan with a red cost threshold, PNG download, node-type filter and find (p.147) — a later idea for PlanView, outside this design.
- Automation adds Data Masking to the job types, an optional Batch Job History tab, "Attach to Email", runs through the OS scheduler, and needs saved passwords for scheduled runs (p.319-321).
