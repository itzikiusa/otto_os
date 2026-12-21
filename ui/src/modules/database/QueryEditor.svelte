<script lang="ts">
  import { rowMenu } from '../../lib/rowMenu';
  import { focusOnMount } from '../../lib/focusOnMount';
  // SQL / Redis / Mongo editor. Wraps the shared CodeEditor with a server-backed
  // completion source (debounced /db/completion). Cmd/Ctrl+Enter runs; toolbar
  // has Run / Save / Ask AI / Format + ⋯. Results render in the ResultsGrid below.
  import { onDestroy, tick, untrack } from 'svelte';
  import { plural } from '../../lib/plural';
  import type { CompletionContext, CompletionResult } from '@codemirror/autocomplete';
  import { syntaxTree } from '@codemirror/language';
  import { isInertAt, snippetCompletions, toCompletions } from './completion-gate';
  import { STAR_RE, expandStarAt, tableHover } from './sqlColumns';
  import type { EditorState } from '@codemirror/state';
  import CodeEditor from '../../lib/components/CodeEditor.svelte';
  import { loadCmLang } from '../../lib/components/cm-langs';
  import { sqlDialectForKind } from '../../lib/sql-dialects';
  import ResultsGrid from './ResultsGrid.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  // Dialogs & on-demand panels: off the workbench's first paint.
  const MultiRunLazy = lazyComponent(() => import('./MultiRunDialog.svelte'));
  const PgWorkspaceLazy = lazyComponent(() => import('./PgWorkspace.svelte'));
  let pgWorkspace = $state.raw<{ mode: 'measure' | 'transaction'; initial: string; target: ReturnType<typeof captureTarget> } | null>(null);
  function openPgWorkspace(mode: 'measure' | 'transaction') {
    const active = queryVars.filter(n => !tab.vars[n]?.skip);
    const values = Object.fromEntries(active.map(n => [n, renderVar(tab.vars[n] ?? defaultVarSpec(), splitMode)]));
    const sql = currentStatement();
    pgWorkspace = { mode, initial: active.length ? substituteVars(sql, values, splitMode) : sql, target: captureTarget() };
  }
  const PlanViewLazy = lazyComponent(() => import('./PlanView.svelte'));
  const QueryBuilderLazy = lazyComponent(() => import('./QueryBuilder.svelte'));
  const VarsPromptLazy = lazyComponent(() => import('./VarsPrompt.svelte'));
  import { dbHandoff, prefillVarType } from './handoff.svelte';
  import { databaseAccessChild } from '../../lib/access-options';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { captureTarget } from './workbenchTargets';
  import { database, effectiveViewMode, isSavedQueryDirty, viewModeReason, TAB_HISTORY_PREFIX, type QueryTab } from '../../lib/stores/database.svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { isTouchFirst } from '../../lib/enterSends';
  import { toasts } from '../../lib/toast.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { editorBar, type EditorBar } from './workbenchBar.svelte';
  import { confirmRun, settingsMenuItems, settingsSummary as querySettingsSummary, setMask } from './query-settings';
  import { closedTabCount, discardConfirmPrompt, moveTab, popClosedTab, pushClosedTabs, tabDrag } from './queryTabClose';
  import { clipHistory } from '../../lib/stores/clipHistory.svelte';
  import { parkedEditCount } from '../../lib/database/grid-tab-state';
  import { confirmer } from '../../lib/confirm.svelte';
  import type { MongoshInfo } from '../../lib/api/types';
  import TxSessionNotice from './TxSessionNotice.svelte';
  import {
    statementAtCursor, runMarkRange,
    analyzeStatement,
    extractVars,
    substituteVars,
    renderVar,
    defaultVarSpec,
    looksLikeMongoshScript,
    type SplitMode,
    type VarSpec,
  } from '../../lib/database/sql-util';
  import { splitModeFor } from '../../lib/database/sql-dialect';
  import { tabLabel } from '../../lib/stores/database/statement';
  import { loadErrorText } from '../../lib/loadError';
  import { api } from '../../lib/api/client';
  import { paneResizer } from '../../lib/paneResizer';
  import { openTableAtPoint } from './sql-table-link';

  const tab = $derived(database.tab);
  const visual = $derived(tab.mode === 'visual' && database.supportsBuilder); // the builder edits the statement

  // The result view the grid renders, resolved here (not in ResultsGrid, which
  // is also mounted without a tab): the tab's own pick → the auto-Vertical
  // column threshold → the connection's remembered pick → the engine default.
  const viewInputs = $derived({
    tabPick: tab.viewMode ?? null,
    connPick: database.connView,
    columnCount: tab.result?.columns.length ?? 0,
    // Per engine: MongoDB auto-verticals wide results by default, the SQL
    // engines keep the grid unless the user opted in (Settings → Appearance).
    autoVerticalCols: ui.dbAutoVerticalFor(database.capabilities?.engine),
    engine: database.capabilities?.engine ?? null,
  });
  const viewMode = $derived(effectiveViewMode(viewInputs));
  const viewReason = $derived(viewModeReason(viewInputs));

  // Editor language (drives syntax highlighting): a small Redis highlighter for
  // redis; JavaScript for Mongo — native queries are JS-like (`db.coll.find({…})`,
  // aggregate pipelines, BSON literals), so JS colourizes them properly (the
  // SELECT subset still reads fine as JS); SQL for mysql / clickhouse.
  const lang = $derived(
    database.queryLanguage === 'redis'
      ? 'redis'
      : database.queryLanguage === 'mongo'
        ? 'js'
        : 'sql',
  );
  // The SQL pack is static in cm-langs.ts; Redis, the Mongo editor's JS pack
  // and the document editors' JSON pack load on demand. Warm them as soon as
  // such a connection is active so the workbench doesn't open them plain.
  $effect(() => {
    if (lang === 'redis') void loadCmLang('redis').catch(() => {});
    if (lang !== 'js') return;
    for (const ext of ['js', 'json']) void loadCmLang(ext).catch(() => {});
  });
  // The connection's SQL dialect: it decides what the editor tokenizes as a
  // string or comment (MySQL `\'` escapes and `#` comments), which gates
  // completion inside literals and scopes the completion span to a statement.
  const sqlDialect = $derived(sqlDialectForKind(database.selectedConn?.kind));
  // Re-key the editor on the tab's STABLE uid + engine so it rebuilds cleanly
  // per query tab — and so its undo history (lib/editor-history.ts) keys on an
  // identity that survives remounts and reloads (`tab.id` is renumbered).
  const editorPath = $derived(`query-${tab.uid}.${lang}`);
  /** Shared-store history key for an editor path: `dbtab:<uid>`; masked tabs
   *  keep history in memory only (it holds every pasted string). */
  function historyKeyFor(p: string): { key: string; persist: boolean } | null {
    const m = /^query-(.+)\.[a-z]+$/.exec(p);
    if (!m) return null;
    const t = database.tabByUid(m[1]);
    if (!t) return null; // closed tab — nothing to keep
    return { key: TAB_HISTORY_PREFIX + t.uid, persist: !t.mask };
  }
  let codeEditor: ReturnType<typeof CodeEditor> | undefined = $state();
  let editHostEl: HTMLDivElement | undefined = $state();
  /** ⌥⌘V / toolbar: pick a copy made in Otto and insert it at the cursor. */
  async function openClipPicker(anchor?: Element | null): Promise<void> {
    await clipHistory.load();
    const entries = clipHistory.entries;
    const oneLine = (t: string): string => {
      const flat = t.replace(/\s+/g, ' ').trim();
      return flat.length > 80 ? `${flat.slice(0, 79)}…` : flat;
    };
    ctxMenu.showAt(
      anchor ?? editHostEl,
      entries.length === 0
        ? [{ label: clipHistory.enabled ? 'Nothing copied in Otto yet' : 'Clipboard history is off (Settings → Appearance)', disabled: true }]
        : [
            ...entries.map((e) => ({
              label: oneLine(e.text),
              icon: e.pinned ? 'pin' : 'copy',
              hint: e.source,
              title: e.text.length > 400 ? `${e.text.slice(0, 400)}…` : e.text,
              action: () => codeEditor?.insertText(e.text),
            })),
            { separator: true, pinned: true },
            { label: 'Clear unpinned', icon: 'trash', pinned: true, action: () => clipHistory.clear() },
          ],
      { filter: entries.length > 0, filterPlaceholder: 'Filter copies made in Otto…', maxVisible: 30 },
    );
  }
  // Statement separator + lexing: redis is one command per line; others use
  // `;`, lexed per engine (Postgres: dollar quotes, no `#` comments, `\` only
  // escapes in E'…') — `sql-dialect.ts`. Variables render per engine too.
  const splitMode = $derived<SplitMode>(
    database.queryLanguage === 'redis' ? 'line' : splitModeFor(database.selectedConn?.kind),
  );
  // Live selection + cursor (from CodeEditor) → run only the selected/current
  // statement instead of the whole buffer. Plain (non-reactive) on purpose:
  // only run() reads it, and `text` is a lazy getter — nothing re-renders or
  // copies the selection per cursor move. CodeEditor re-announces it whenever
  // it switches documents (tab switch), so it never describes another tab.
  let editorSel = $state.raw<{ readonly text: string; cursor: number }>({ text: '', cursor: 0 });
  let hasSelection = $state(false);

  // ── Buffer analysis (statement count, variables, mongosh-script) ─────────
  // Derived from a SETTLED copy of the buffer, not per keystroke: above
  // ANALYZE_SYNC_MAX chars it recomputes only after ANALYZE_IDLE_MS of quiet
  // (one allocation-free pass — `analyzeStatement`). It only drives the "Run
  // all N" button, the Variables bar and the script notice; Run / Run all /
  // Format re-derive from the ACTUAL statement when they execute.
  const ANALYZE_SYNC_MAX = 16_384;
  const ANALYZE_IDLE_MS = 150;
  interface BufferAnalysis {
    count: number;
    vars: string[];
    script: boolean;
  }
  let analysis = $state.raw<BufferAnalysis>({ count: 0, vars: [], script: false });
  let analyzedTabId = -1;
  $effect(() => {
    const text = tab.statement;
    const mode = splitMode;
    const mongo = database.queryLanguage === 'mongo';
    const id = tab.id;
    const apply = (): void => {
      const r = analyzeStatement(text, mode);
      const script = mongo && looksLikeMongoshScript(text);
      const prev = untrack(() => analysis);
      analyzedTabId = id;
      // Keep the identity when nothing changed so `{#each queryVars}` and the
      // toolbar don't re-render on every settle.
      if (r.count === prev.count && script === prev.script && sameList(r.vars, prev.vars)) return;
      analysis = { count: r.count, vars: r.vars, script };
    };
    // A tab switch (or a small buffer) is analysed at once — a new tab must
    // never show the previous tab's Variables bar.
    if (text.length <= ANALYZE_SYNC_MAX || id !== analyzedTabId) {
      apply();
      return;
    }
    const h = setTimeout(apply, ANALYZE_IDLE_MS);
    return () => clearTimeout(h);
  });
  // Mark the statement ⌘↵ will run when there is a choice (a scan per caret move, so not in huge buffers).
  const runMark = $derived(analysis.count > 1 && !analysis.script && !hasSelection && tab.statement.length <= 65_536 ? runMarkRange(tab.statement, editorSel.cursor, splitMode) : null);
  function sameList(a: string[], b: string[]): boolean {
    return a.length === b.length && a.every((v, i) => v === b[i]);
  }
  /** Synchronous mongosh-script check for the run paths (the settled
   *  `isMongoshScript` may lag the buffer by ANALYZE_IDLE_MS). */
  function isScriptNow(): boolean {
    return database.queryLanguage === 'mongo' && looksLikeMongoshScript(tab.statement);
  }
  // Variables the current tab's statement references (:name / {name}).
  const queryVars = $derived(analysis.vars);
  let varsBarEl = $state<HTMLElement | null>(null);
  // Run-time prompt for query variables without a value (VarsPrompt): the
  // base statement is kept so the run resumes once the values are filled in.
  let varsPrompt = $state<{ names: string[]; base: string; target: ReturnType<typeof captureTarget> } | null>(null);
  // Opening a saved query that references placeholders pre-opens the prompt
  // (`openSavedQuery` lives in the store, so this hooks the tab's savedQueryId).
  let prevSavedId: string | undefined;
  $effect(() => {
    const id = tab.savedQueryId;
    if (id && id !== prevSavedId) {
      const names = extractVars(tab.statement, splitMode).filter((n) => !tab.vars[n]?.skip);
      const missing = names.filter((n) => !(tab.vars[n]?.value ?? '').trim());
      if (missing.length > 0) varsPrompt = { names: missing, base: tab.statement, target: captureTarget() };
    }
    prevSavedId = id;
  });

  // Mongosh SCRIPT notice: when the buffer is real JavaScript (consts,
  // functions, control flow — mirrors the daemon's detection), Run executes it
  // through the actual `mongosh` CLI. Probe the daemon for the binary the
  // FIRST time a script is detected so a missing mongosh becomes an inline
  // install hint here, before the run — never a surprise run-time error.
  const isMongoshScript = $derived(analysis.script);
  let mongoshInfo = $state.raw<MongoshInfo | null>(null);
  /** Why the probe itself failed (a timeout, a 403, an unreachable daemon) —
   *  kept apart from `mongoshInfo` so a failed CHECK never reads as "mongosh
   *  is not installed" and tells the person to install what they may have. */
  let mongoshProbeError = $state<string | null>(null);
  let mongoshProbed = false;
  async function probeMongosh(): Promise<void> {
    mongoshInfo = null; // back to "checking…" while the re-probe runs
    mongoshProbeError = null;
    try {
      mongoshInfo = await api.get<MongoshInfo>('/db/mongosh');
    } catch (e) {
      mongoshProbeError = loadErrorText(e);
    }
  }
  $effect(() => {
    if (!isMongoshScript || mongoshProbed) return;
    mongoshProbed = true;
    void probeMongosh();
  });

  // The profile's own database, which an unscoped run uses.
  const profileDb = $derived((database.selectedConn?.params?.db as string | undefined) || null);

  // Inline rename (double-click a chip).
  let renaming = $state<number | null>(null);
  let renameText = $state('');
  function startRename(i: number, t: QueryTab): void {
    renaming = i;
    renameText = t.name && t.name !== 'Query' ? t.name : tabLabel(t, i);
  }
  function commitRename(t: QueryTab): void {
    const v = renameText.trim();
    if (v) {
      t.name = v;
      // Persist the rename — the store's tab persistence is private, but
      // switchTab to the SAME index is a no-op that flushes it.
      database.switchTab(database.activeTab);
    }
    renaming = null;
  }

  // ── Reopen closed tab (⇧⌥⌘W) ─────────────────────────────────────────────
  // ⌥⌘W / ✕ discard an unsaved buffer instantly; the last few closed tabs of
  // each connection stay reopenable for the session (closedTabStacks).
  /** Push the non-empty buffers among `tabs` onto the reopen stack (oldest out). */
  function rememberClosed(tabs: QueryTab[]): void {
    const worth = tabs
      .filter((t) => t.statement.trim())
      .map((t) => ({
        name: t.name,
        statement: t.statement,
        vars: Object.fromEntries(Object.entries(t.vars ?? {}).map(([k, v]) => [k, { ...v }])),
        timeout_ms: t.timeout_ms ?? null,
        mask: !!t.mask,
        savedQueryId: t.savedQueryId, savedBase: t.savedBase,
        mode: t.mode, builder: t.builder, continue_on_error: t.continue_on_error,
        viewMode: t.viewMode ?? null,
        agent: t.agent ? { ...t.agent } : null,
        uid: t.uid,
      }));
    pushClosedTabs(database.selectedConnId ?? '', worth);
  }
  const savedStatementById = $derived(new Map(database.savedQueries.map((q) => [q.id, q.statement])));
  const isSavedDirty = (t: QueryTab): boolean => isSavedQueryDirty(t, savedStatementById);
  /** Pending cell edits on a tab (live for active tab, parked for others). */
  function pendingEditsFor(t: QueryTab): number {
    return t === database.tab ? database.livePendingEdits : parkedEditCount(t.uid);
  }
  /** Un-applied grid edits a closing tab would lose: live grid for active, parked for others. */
  function unappliedEdits(closing: QueryTab[]): number {
    return closing.reduce((n, t) => n + pendingEditsFor(t), 0);
  }
  /** Ask before a close throws away un-applied cell edits or unsaved saved-query changes. */
  async function okToDiscard(closing: QueryTab[]): Promise<boolean> {
    const prompt = discardConfirmPrompt(unappliedEdits(closing), closing.filter(isSavedDirty).map((t) => t.name), closing.filter((t) => t.running).length);
    return prompt ? confirmer.ask(prompt.body, { title: prompt.title, confirmLabel: prompt.confirmLabel ?? 'Discard', danger: true }) : true;
  }
  async function closeTabAt(i: number): Promise<void> {
    const t = database.tabs[i];
    if (t && !t.pinned && !(await okToDiscard([t]))) return;
    if (database.tabs[i] !== t) return; // the strip changed while asking
    // A pinned tab doesn't close (the store toasts "Unpin to close") — so it
    // must not land on the reopen stack as if it had.
    if (t && !t.pinned) rememberClosed([t]);
    database.closeTab(i);
  }
  // A confirmation covers exactly the tabs shown when it opened. A new tab,
  // pin change or connection switch must never expand that discard set.
  async function closeGroup(pick: (t: QueryTab, i: number) => boolean, apply: () => void): Promise<void> {
    const conn = database.selectedConnId, strip = [...database.tabs];
    const closing = strip.filter(pick);
    if (!(await okToDiscard(closing))) return;
    const now = database.tabs.filter(pick);
    if (conn !== database.selectedConnId || strip.length !== database.tabs.length ||
        strip.some((t, i) => database.tabs[i] !== t) || now.length !== closing.length ||
        closing.some((t, i) => now[i] !== t)) return;
    rememberClosed(closing);
    apply();
  }
  function closeOthersAt(i: number) {
    return closeGroup((t, idx) => idx !== i && !t.pinned, () => database.closeOtherTabs(i));
  }
  function closeRightAt(i: number) {
    return closeGroup((t, idx) => idx > i && !t.pinned, () => database.closeTabsToRight(i));
  }
  function closeAll() {
    return closeGroup(t => !t.pinned, () => database.closeAllTabs());
  }
  function reopenClosedTab(): void {
    const payload = popClosedTab(database.selectedConnId ?? '');
    if (!payload) return;
    database.newTab(payload.statement);
    const nt = database.tab;
    Object.assign(nt, payload, {
      vars: Object.fromEntries(Object.entries(payload.vars ?? {}).map(([k, v]) => [k, { ...v }])),
      agent: payload.agent ? { ...payload.agent } : null,
      uid: payload.uid || nt.uid,
    });
    database.switchTab(database.activeTab); // same-index no-op → persists tabs
  }
  // Tab strip right-click: pin/unpin, rename, close / close others / close to the right / close all.
  function tabMenu(e: MouseEvent, i: number, t: QueryTab): void {
    const anyPinned = database.tabs.some((x) => x.pinned);
    const keeps = anyPinned ? ' (keeps pinned tabs)' : '';
    const others = database.tabs.filter((x, idx) => idx !== i && !x.pinned).length;
    const toRight = database.tabs.filter((x, idx) => idx > i && !x.pinned).length;
    ctxMenu.show(e, [
      { label: t.pinned ? 'Unpin tab' : 'Pin tab', icon: 'pin', action: () => database.togglePinTab(i) },
      { label: 'Rename', icon: 'edit', action: () => startRename(i, t) },
      ...[['Move left', i - 1], ['Move right', i + 1]].map(([label, to]) => ({ label: label as string, disabled: to === -1 || to === database.tabs.length, action: () => moveTab(database, i, to as number) })),
      ...(database.supportsBuilder ? [{ label: 'Open in Builder', icon: 'layers' as const, disabled: t.mode === 'visual', action: () => { database.switchTab(i); database.setTabMode('visual', i); } }] : []),
      { separator: true },
      { label: 'Close', icon: 'x', disabled: !!t.pinned, action: () => void closeTabAt(i) },
      { label: `Close others${keeps}`, disabled: others === 0, action: () => void closeOthersAt(i) },
      { label: `Close to the right${keeps}`, disabled: toRight === 0, action: () => void closeRightAt(i) },
      { label: `Close all${keeps}`, icon: 'x', action: () => void closeAll() },
      { label: 'Reopen closed tab', hint: '⇧⌥⌘W', disabled: closedTabCount(database.selectedConnId ?? '') === 0, action: reopenClosedTab },
    ]);
  }
  // Word boundary the completion replaces (identifiers, incl. dotted prefixes).
  const TOKEN_RE = /[\w$.]*$/;
  /** Quiet time after the last keystroke before a completion request goes out
   *  (on top of CodeMirror's own activate-on-typing delay). */
  const COMPLETION_DELAY_MS = 120;
  /** The completion request carries at most this much text around the cursor
   *  — the daemon only analyses the statement the cursor is in. */
  const CTX_BEFORE = 8192;
  const CTX_AFTER = 2048;
  /** True when the cursor sits in a literal/comment where completion is noise
   *  (e.g. editing INSERT … VALUES data) — see `completion-gate.ts`. */
  function inInertNode(state: EditorState, pos: number): boolean {
    return isInertAt(state, pos, database.queryLanguage === 'mongo');
  }
  /**
   * The span sent to the daemon: the top-level statement around the cursor
   * (lang-sql `Statement`, JS `ExpressionStatement`; the line for redis),
   * clamped to CTX_BEFORE/CTX_AFTER. Never the whole buffer — that shipped a
   * 150 KB script twice per completion request.
   */
  function completionSpan(state: EditorState, pos: number): { from: number; to: number } {
    const doc = state.doc;
    let from = Math.max(0, pos - CTX_BEFORE);
    let to = Math.min(doc.length, pos + CTX_AFTER);
    let stmtFrom = -1;
    if (splitMode === 'line') {
      const line = doc.lineAt(pos);
      stmtFrom = line.from;
      to = Math.min(to, line.to);
    } else {
      let n = syntaxTree(state).resolveInner(pos, -1);
      while (n.parent && n.parent.parent) n = n.parent;
      if (n.parent) {
        stmtFrom = n.from;
        to = Math.min(to, n.to);
      }
    }
    if (stmtFrom >= from) {
      from = stmtFrom;
    } else if (from > 0) {
      // Clamped inside a long statement: start at the next line so the window
      // doesn't open mid-token (bounded — never walk back to a far line start).
      const line = doc.lineAt(from);
      if (line.from !== from && line.to < pos) from = line.to + 1;
    }
    return { from, to };
  }
  // Server-driven completion source. Each query waits COMPLETION_DELAY_MS, then
  // asks the daemon once. It is NOT aborted by ordinary typing (no
  // `onDocChange`): CodeMirror keeps a pending query alive while the word grows
  // and then filters its answer through `validFor`, so a word typed during the
  // request costs ONE request instead of an abort + a fresh request per key.
  // (The daemon builds a cold schema snapshot in a detached task, so even a
  // dropped request's build completes and is cached.) CodeMirror still aborts
  // it — timer + fetch — on a cursor jump, Escape or a non-typing edit. A
  // `truncated` answer (the daemon capped the list for the typed word) has no
  // `validFor`, so the next keystroke re-asks with the longer word.
  let inflight: AbortController | null = null;
  // CodeMirror can destroy a pending completion without dispatching its context
  // abort. Cancel our debounce too, before it reads this editor's derived mode.
  let completionDisposed = false;
  onDestroy(() => {
    completionDisposed = true;
    inflight?.abort();
  });
  function completionSource(ctx: CompletionContext): Promise<CompletionResult | null> | null {
    if (completionDisposed) return null;
    const before = ctx.matchBefore(TOKEN_RE);
    const word = before?.text ?? '';
    // Only auto-open when there's a token or the user explicitly triggered.
    if (!ctx.explicit && word.length === 0) return null;
    // Numbers, string values and comments: nothing to complete while TYPING.
    // An explicit Ctrl-Space still completes there (a column name inside a
    // Mongo `$expr` string, a dynamic-SQL string, a mis-tokenized region).
    if (!ctx.explicit && (/^\d/.test(word) || inInertNode(ctx.state, ctx.pos))) return null;
    // Where the accepted completion is inserted, and what text the popup filters
    // against. A leading qualifier is NOT part of the identifier, so only the
    // segment after the last dot is replaced/matched (the qualifier stays, labels
    // are bare). This applies to:
    //   • SQL `alias.`/`db.`/`table.` qualifiers, and
    //   • Mongo's `db.` / `db.<coll>.` SELECTOR (collection / method completion).
    // But a Mongo embedded FIELD path (`addr.city`, inside `find({…})`) IS the
    // identifier and must be replaced/matched WHOLE — else the collection labels
    // never match the typed `db.` and the popup shows nothing. Distinguish the
    // two by the `db.` selector prefix.
    let from = before ? before.from : ctx.pos;
    if (before) {
      const stripQualifier = database.queryLanguage !== 'mongo' || before.text.startsWith('db.');
      if (stripQualifier) {
        const dot = before.text.lastIndexOf('.');
        if (dot >= 0) from = before.from + dot + 1;
      }
    }
    const { state, pos } = ctx;
    return new Promise((resolve) => {
      inflight?.abort();
      const ac = new AbortController();
      inflight = ac;
      const timer = setTimeout(async () => {
        if (completionDisposed || ac.signal.aborted) { resolve(null); return; }
        // Sliced HERE, after the quiet period — not per keystroke.
        const span = completionSpan(state, pos);
        const prefix = state.sliceDoc(span.from, pos);
        // Text after the cursor lets the server resolve the FROM table list even
        // when the cursor sits in the SELECT list before it.
        const suffix = state.sliceDoc(pos, span.to);
        const schema = database.schemaRoot;
        const issued = captureTarget();
        const valid = database.completions.capture(issued.conn?.id ?? '');
        const current = () => {
          if (!issued.current()) return false;
          if (valid() && schema === database.schemaRoot && !database.schemaLoading) return true;
          toasts.info('Schema changed', 'Discarded an outdated suggestion. Refresh the schema and try again.');
          return false;
        };
        const { items, truncated } = valid() ? await database.complete(prefix, suffix, undefined, ac.signal) : {items:[], truncated:false};
        if (inflight === ac) inflight = null;
        if (ac.signal.aborted || !issued.current()) return resolve(null);
        const options = [...(word ? snippetCompletions(database.savedQueries) : []), ...(items.length && current() ? toCompletions(items, current) : [])];
        if (ac.signal.aborted || options.length === 0) {
          resolve(null);
          return;
        }
        if (database.selectedConnId) database.conn?.touchActivity?.(database.selectedConnId);
        resolve(truncated ? { from, options } : { from, options, validFor: TOKEN_RE });
      }, COMPLETION_DELAY_MS);
      ac.signal.addEventListener('abort', () => {
        clearTimeout(timer);
        if (inflight === ac) inflight = null;
        resolve(null);
      }, { once: true });
      ctx.addEventListener('abort', () => ac.abort());
    });
  }
  const DDL_STMT_RE = /^\s*(?:CREATE|ALTER|DROP|RENAME|TRUNCATE)\b/i;
  function runAndTrack(sql?: string, transient = false): void {
    const connId = database.selectedConnId;
    const p = sql === undefined ? database.runQuery() : database.runQuery(sql, undefined, { transient });
    void p.then((res) => {
      if (!res || !connId) return;
      database.conn?.touchActivity?.(connId);
      if (DDL_STMT_RE.test(sql ?? tab.statement)) database.objects?.invalidateCache?.(connId);
    });
  }
  // Substitute query-level variables into `base` and execute it (transient — never overwrites the tab).
  function execBase(base: string): void {
    if (!canQuery) return;
    if (!base.trim()) { runAndTrack(); return; }
    const names = extractVars(base, splitMode).filter((n) => !tab.vars[n]?.skip);
    const missing = names.filter((n) => !(tab.vars[n]?.value ?? '').trim());
    if (missing.length > 0) {
      varsPrompt = { names: missing, base, target: captureTarget() };
      return;
    }
    const rendered = Object.fromEntries(names.map((n) => [n, renderVar(tab.vars[n] ?? defaultVarSpec(), splitMode)]));
    const finalSql = names.length > 0 ? substituteVars(base, rendered, splitMode) : base;
    const target = captureTarget();
    void confirmRun(finalSql, target.conn, target.conn?.id, target).then((ok) => {
      if (!ok) return;
      if (!target.current()) return void target.onChanged();
      runAndTrack(finalSql, true);
    });
  }
  const canQuery = $derived(!!database.selectedConnId && ['db_query','db_data','db_schema'].some(op=>resourceAccess.can('connection',database.selectedConnId!,op,'database','edit',databaseAccessChild(database.activeDb))));
  // Why Run is disabled — a disabled button must say why (the normal tooltip
  // describes what Run WOULD do, which reads as a dead button here).
  const noQueryReason = $derived(
    database.selectedConnId
      ? 'You have no query access to this connection (or this database) — ask its owner for access'
      : 'Pick a connection first',
  );
  $effect(()=>{if(database.selectedConnId)void resourceAccess.load('connection',database.selectedConnId,databaseAccessChild(database.activeDb));});
  function run(): void {
    if (!canQuery) return;
    // While a query is running, ⌘↵ (and the editor's submit) must NOT silently
    // abort-and-restart — stopping is an explicit act (the Stop button / Esc).
    if (tab.running) return;
    // A mongosh SCRIPT is INDIVISIBLE. `statementAtCursor` cuts on top-level
    // `;`, which for real JavaScript slices the file into fragments that share
    // no scope — running one alone either does nothing visible (the leading
    // `const …;`) or dies on an undefined variable from an earlier fragment.
    // With no explicit selection, Run therefore executes the whole buffer,
    // exactly what the script notice above the editor promises.
    if (isScriptNow() && !editorSel.text.trim()) {
      execBase(tab.statement);
      return;
    }
    const stmt = currentStatement(); // never execBase(''): that runs the whole buffer
    if (!stmt.trim()) return void toasts.info('No statement at the cursor', 'Put the cursor in a statement, or use Run all.');
    execBase(stmt);
  }
  const currentStatement = (): string => visual ? tab.statement : editorSel.text.trim() ? editorSel.text : statementAtCursor(tab.statement, editorSel.cursor, splitMode);
  // Run the WHOLE buffer as one multi-statement batch (the backend splits it and
  // returns one result set per statement — the grid shows a result switcher).
  const stmtCount = $derived(analysis.count);
  /** Whether the buffer holds anything but whitespace — stops at the first
   *  non-space char instead of trimming the whole buffer per render. */
  const hasStatement = $derived(/\S/.test(tab.statement));
  function runAll(): void {
    if (!canQuery) return;
    execBase(tab.statement);
  }
  // "Run on…": the selection (else the whole buffer) on several targets and/or
  // once per placeholder value — MultiRunDialog owns the whole flow.
  let multiRun = $state.raw<{ statement: string } | null>(null);
  function openMultiRun(): void {
    if (!canQuery || !hasStatement) return;
    multiRun = { statement: editorSel.text.trim() ? editorSel.text : tab.statement };
  }
  // Workbench "Send to → Database — Run on…": once this connection can query,
  // open the parked script in a NEW tab with its placeholder values and show
  // the Run on… sheet (setup stage — nothing runs without the user).
  $effect(() => {
    if (!dbHandoff.pending || !canQuery) return;
    untrack(() => {
      const p = dbHandoff.take();
      if (!p) return;
      database.newTab(p.statement);
      for (const [name, value] of Object.entries(p.vars)) {
        if (value.trim()) database.setVar(name, { value, type: prefillVarType(value) });
      }
      multiRun = { statement: p.statement };
    });
  });
  // Draggable per-tab split between editor and results.
  const perTabH = new Map<number, number>();
  let editorH = $state(240);
  let resizing = $state(false);
  // Height to restore when collapsing the maximize toggle.
  let prevEditorH = $state(0);
  /** Fraction of the pane the editor gets before a tab has any result. */
  const UNRUN_FRACTION = 0.85;
  function defaultEditorH(hasResult: boolean): number {
    const max = maxEditorH();
    if (!hasResult) return max;
    const vh = typeof window !== 'undefined' ? window.innerHeight : 1000;
    // Fit the statement: a one-line `SELECT * FROM t` (a table opened from the
    // tree) gets a compact editor and the grid gets the room; a long query
    // gets up to ~42% of the window.
    const lines = (tab?.statement ?? '').split('\n').length;
    const fit = 56 + Math.min(lines, 30) * 19;
    // Preserve four visible lines for short queries and return 32 px to the grid.
    return Math.max(100, Math.min(max, Math.round(vh * 0.42), fit));
  }
  // Adopt this tab's remembered height whenever the active tab changes, and
  // shrink the editor off its "nothing to show yet" size the first time the tab
  // RUNS — not when its result lands. Shrinking on arrival moved the whole
  // results area up by a third of the window at the exact moment the rows
  // appeared (the "table jumps when I open it" bug); shrinking at Run time
  // lets the results frame (loading skeleton → rows) sit still.
  const planShown = $derived(database.planOpen && !!database.queryPlan && database.runs.planTabUid === tab?.uid);
  let lastTabId = -1;
  let lastHadResult = false;
  $effect(() => {
    const id = tab?.id ?? -1;
    // Explain also needs the output pane before this tab has run a query.
    const hasResult = !!(tab?.result || tab?.running || tab?.error || planShown);
    if (id !== lastTabId) {
      lastTabId = id;
      lastHadResult = hasResult;
      editorH = perTabH.get(id) ?? loadEditorH(hasResult);
      return;
    }
    if (hasResult && !lastHadResult) {
      lastHadResult = true;
      // Only auto-shrink a tab the user has never sized by hand.
      if (!perTabH.has(id)) editorH = defaultEditorH(true);
    } else if (!hasResult && lastHadResult) {
      lastHadResult = false;
    }
  });
  function loadEditorH(hasResult: boolean): number {
    if (!hasResult) return defaultEditorH(false);
    try {
      const v = Number(localStorage.getItem('db.editorH'));
      return Number.isFinite(v) && v > 80 ? Math.min(v, maxEditorH()) : defaultEditorH(true);
    } catch {
      return defaultEditorH(true);
    }
  }
  const minEditorH = $derived(visual ? Math.min(560, maxEditorH()) : 100); // the canvas gets most of it; clause tabs below
  function maxEditorH(): number {
    const vh = typeof window !== 'undefined' ? window.innerHeight : 1000;
    return Math.max(180, vh - 260);
  }
  // Soft-wrap long lines in the editor. ON by default: unwrapped long lines
  // (a pasted INSERT dump) make every keystroke re-lay out every rendered line
  // — 20–41 ms/key in WebKit at 150 KB, vs ~3 ms wrapped. Per device, like the
  // editor height.
  const WRAP_KEY = 'db.editorWrap';
  let wrapLines = $state(loadWrap());
  function loadWrap(): boolean {
    try {
      return localStorage.getItem(WRAP_KEY) !== '0';
    } catch {
      return true;
    }
  }
  function setWrap(on: boolean): void {
    wrapLines = on;
    try {
      localStorage.setItem(WRAP_KEY, on ? '1' : '0');
    } catch {
      /* ignore */
    }
  }
  function persistEditorH(): void {
    // Per-tab in memory (the tab itself is session state), plus one global
    // fallback on disk so a fresh tab opens at a size you already liked.
    if (tab) perTabH.set(tab.id, editorH);
    try {
      localStorage.setItem('db.editorH', String(Math.round(editorH)));
    } catch {
      /* ignore */
    }
  }
  let stopEditorResize: (() => void) | null = null;
  onDestroy(() => stopEditorResize?.());
  function startResize(e: PointerEvent): void {
    e.preventDefault(); stopEditorResize?.();
    resizing = true;
    const startY = e.clientY, startH = editorH;
    let raf = 0;
    let pendingY = startY;
    const onMove = (ev: PointerEvent): void => {
      pendingY = ev.clientY;
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        editorH = Math.max(minEditorH, Math.min(maxEditorH(), startH + (pendingY - startY)));
      });
    };
    const onUp = (): void => {
      if (raf) { cancelAnimationFrame(raf); raf = 0; }
      resizing = false; persistEditorH();
      window.removeEventListener('pointermove', onMove); window.removeEventListener('pointerup', onUp); window.removeEventListener('pointercancel', onUp);
      if (stopEditorResize === onUp) stopEditorResize = null;
    };
    stopEditorResize = onUp;
    window.addEventListener('pointermove', onMove); window.addEventListener('pointerup', onUp); window.addEventListener('pointercancel', onUp);
  }
  function setEditorH(h: number): void {
    editorH = h;
    persistEditorH();
  }
  // Double-click the grip to expand the editor to (nearly) full height, and again
  // to restore the prior height — a quick way to focus on a long query.
  function toggleExpand(): void {
    const max = maxEditorH();
    if (editorH < max - 8) {
      prevEditorH = editorH;
      editorH = max;
    } else {
      editorH = prevEditorH > 80 ? prevEditorH : defaultEditorH(!!tab?.result);
    }
    persistEditorH();
  }
  /** ⇧⌘E — same toggle, reachable from the keyboard. */
  function toggleMaxEditor(): void {
    toggleExpand();
  }
  // ── Save query ──────────────────────────────────────────────────────────
  let saving = $state.raw<QueryTab | null>(null);
  let saveName = $state('');
  let savePending = $state(false);
  const savedLinked = $derived(!!tab?.savedQueryId && database.savedQueries.some((q) => q.id === tab.savedQueryId));
  async function saveInPlace(): Promise<void> {
    if (savePending) return;
    savePending = true;
    try { if (await database.saveActiveTab('')) { saving = null; saveName = ''; } } finally { savePending = false; }
  }
  async function openSave(): Promise<void> {
    if (savePending) return;
    saveName = tab.name && tab.name !== 'Query' ? tab.name : '';
    saving = tab;
    await tick();
  }
  /** Primary save: update the linked saved query in place, else create a new one
   *  (a name is required only for the create case). */
  async function confirmSave(): Promise<void> {
    if (saving !== tab || savePending || (!savedLinked && !saveName.trim())) return;
    savePending = true;
    try {
      const saved = await database.saveActiveTab(saveName);
      if (saved) { saving = null; saveName = ''; }
    } finally { savePending = false; }
  }
  /** Always create a fresh saved query from the current statement (a name is
   *  required). Lets the user fork a saved query without overwriting it. */
  async function confirmSaveAsNew(): Promise<void> {
    const name = saveName.trim();
    if (saving !== tab || savePending || !name) return;
    savePending = true;
    try {
      const saved = await database.saveQuery(name, tab.statement);
      if (saved) { saving = null; saveName = ''; }
    } finally { savePending = false; }
  }
  const canEdit = $derived(ws.myRole !== 'viewer');
  // ── DB Assistant entry point ─────────────────────────────────────────────────
  // ONE "Ask AI" button. Its menu picks the assistant's task — draft a query
  // from English (`nl`), a free-form question (`ask`), or explain / optimize
  // the query in the editor (`investigate`, seeded with that statement). Each
  // opens the same embedded DB Assistant panel beside the editor: a real,
  // file-backed agent that runs read-only against the DB in its own live shell
  // (see DbAssistantPanel). Explain (the EXPLAIN query plan) is not AI — it
  // lives in ⋯ as "Query plan".
  const canAssist = $derived(canQuery && auth.can('agents', 'edit'));
  /** The selection, else the whole buffer — what "explain this query" means. */
  function editorQuery(): string {
    return (editorSel.text.trim() ? editorSel.text : tab.statement).trim();
  }
  function assistOnQuery(task: string): void {
    const q = editorQuery();
    if (!q) return;
    database.openAssist('investigate', `Statement:\n${q}\n\n${task}`);
  }
  function aiItems(): MenuItem[] {
    const noQuery = !editorQuery();
    return [
      { label: 'Write a query from plain English…', icon: 'comment', action: () => database.openAssist('nl') },
      { label: 'Ask about this database…', icon: 'sparkle', action: () => database.openAssist('ask') },
      { separator: true },
      {
        label: 'Explain this query',
        icon: 'info',
        disabled: noQuery,
        title: noQuery ? 'Write a query first' : 'What the query does, step by step, and anything surprising in it',
        action: () => assistOnQuery('Explain what this query does, step by step, and point out anything surprising or risky.'),
      },
      {
        label: 'Optimize this query',
        icon: 'zap',
        disabled: noQuery,
        title: noQuery ? 'Write a query first' : 'Check the plan and indexes and propose a faster equivalent',
        action: () => assistOnQuery('Find why this query could be slow (check its plan and the indexes) and propose a faster equivalent query.'),
      },
    ];
  }
  // Query settings gear (query-settings.ts): a dot marks a non-default value.
  const settingsSummary = $derived(querySettingsSummary(database.rowLimit, tab));
  const settingsChanged = $derived(settingsSummary !== '');
  function formatNow(): void {
    void database.formatStatement();
    editorSel = { text: '', cursor: 0 };
  }
  /** The Query group of the workbench header's ⋯ (workbenchBar.svelte.ts):
   *  everything the old editor toolbar held besides Run. */
  /** Replace the statement's SELECT * with its columns (C-135). */
  async function expandStarNow(): Promise<void> {
    const before = tab.statement;
    const r = await expandStarAt(before, editorSel.cursor, splitMode);
    if (!r) toasts.info('Nothing to expand', 'The columns of these tables aren’t known — check the FROM list.');
    else if (tab.statement === before) codeEditor?.replaceBufferContent(before.slice(0, r.from) + r.text + before.slice(r.to));
  }
  function queryMenu(trigger: HTMLElement | null): MenuItem[] {
    const runOnTitle = !canQuery ? noQueryReason : !hasStatement ? 'Write a query first' : undefined;
    const items: MenuItem[] = [
      {
        label: 'Run on…',
        icon: 'layers',
        disabled: !canQuery || !hasStatement || tab.running,
        title: runOnTitle ?? 'The same script on several connections / databases, or once per parameter value (preview every final statement first)',
        action: openMultiRun,
      },
    ];
    if (database.selectedConn?.kind === 'postgres' && !database.isGuarded && !tab.mask &&
      resourceAccess.get('connection', database.selectedConn.id)?.mode === 'legacy') {
      items.push(
        { label: 'Compare estimated and measured plans…', icon: 'eye', disabled: !canQuery || !hasStatement || tab.running, action: () => openPgWorkspace('measure') },
        { label: 'Open transaction editor…', icon: 'clock', disabled: !canQuery || tab.running, action: () => openPgWorkspace('transaction') },
      );
    }
    if (database.capabilities?.explain !== false) {
      items.push({
        label: 'Query plan (EXPLAIN)',
        icon: 'eye',
        hint: '⌥⌘E',
        disabled: !hasStatement || tab.running,
        title: 'Show the query plan (EXPLAIN) — a normalized tree with cost warnings (⌥⌘E)',
        action: () => void database.runs.explainPlan({ statement: currentStatement() }),
      });
    }
    items.push(
      { separator: true },
      { label: 'Wrap long lines', checked: wrapLines, action: () => setWrap(!wrapLines) },
      { label: 'Paste from clipboard history…', icon: 'copy', hint: '⌥⌘V', action: () => void openClipPicker(trigger) },
      { separator: true },
      { label: 'Keyboard shortcuts', icon: 'command', action: () => (shortcutsOpen = true) },
    );
    const lead: MenuItem[] = [];
    if (stmtCount > 1 && !isMongoshScript) lead.push({ label: `Run all ${stmtCount} statements`, icon: 'play', hint: '⇧⌘↵', disabled: !canQuery || tab.running, action: runAll });
    const edit: MenuItem[] = [];
    if (database.queryLanguage !== 'redis') edit.push({ label: 'Format', icon: 'format', hint: '⇧⌘F', disabled: !hasStatement || tab.running || isMongoshScript, action: formatNow });
    if (database.capabilities?.sql) edit.push({ label: 'Expand * into columns', icon: 'columns', disabled: !STAR_RE.test(currentStatement()) || tab.running, action: () => void expandStarNow() });
    if (canEdit) edit.push(...(savedLinked ? [
      { label: 'Save query', icon: 'file', hint: '⌘S', disabled: !hasStatement || savePending, action: () => void saveInPlace() },
      { label: 'Save as new…', icon: 'file', hint: '⇧⌘S', disabled: !hasStatement, action: () => void openSave() },
    ] : [{ label: 'Save query…', icon: 'file', hint: '⌘S', disabled: !hasStatement, action: () => void openSave() }]));
    edit.push(
      { label: 'Ask AI', icon: 'sparkle', disabled: !canAssist, title: canAssist ? 'The DB Assistant opens beside the editor' : 'Needs agent access and query permission on this connection', children: aiItems() },
      { label: settingsChanged ? `Query settings · ${settingsSummary}` : 'Query settings', icon: 'gear', children: settingsMenuItems() },
    );
    return [...lead, ...items.slice(0, -5), { separator: true }, ...edit, ...items.slice(-5)];
  }
  $effect(() => { if (visual) untrack(() => { editorSel = { text: '', cursor: 0 }; hasSelection = false; }); }); // a hidden selection must not narrow Run
  const runLabel = $derived(
    hasSelection ? 'Run selection' : isMongoshScript ? 'Run script' : stmtCount > 1 ? 'Run statement' : 'Run',
  );
  function copyRenderedSql(): void {
    const base = editorSel.text.trim() ? editorSel.text : tab.statement;
    const activeNames = queryVars.filter((n) => !tab.vars[n]?.skip);
    const rendered = Object.fromEntries(activeNames.map((n) => [n, renderVar(tab.vars[n] ?? defaultVarSpec(), splitMode)]));
    const finalSql = activeNames.length > 0 ? substituteVars(base, rendered, splitMode) : base;
    void copyWithToast(finalSql, 'Rendered SQL');
  }
  function clearVars(): void {
    for (const n of queryVars) database.setVar(n, { value: '' });
  }
  // The workbench header carries Run (the one primary) and this ⋯: a plain
  // snapshot, re-published when it changes and withdrawn on unmount, so the
  // header never reads this component's state after it is gone.
  $effect(() => {
    const bar: EditorBar = {
      canRun: canQuery,
      runLabel,
      runTitle: !canQuery ? noQueryReason
        : hasSelection ? 'Run the selected text (⌘↵)'
        : isMongoshScript ? 'Run the WHOLE script through mongosh — a script is indivisible, so Run never sends a single ;-delimited fragment (⌘↵)'
        : 'Run the selection, else the statement under the cursor (⌘↵)',
      running: tab.running,
      stmtCount,
      masked: !!tab.mask,
      run,
      runAll,
      stop: () => database.abortQuery(undefined, { report: true }),
      unmask: () => setMask(false),
      menu: queryMenu,
    };
    editorBar.cur = bar;
    return () => {
      if (editorBar.cur === bar) editorBar.cur = null;
    };
  });
  // Keep both surfaces mounted so switching away preserves the cursor,
  // undo history, filters and scroll. A fresh tab always opens for writing.
  const hasResult = $derived(!!tab.result || !!tab.error);
  const output = $derived(hasResult || tab.running || planShown);
  let editorOpen = $state(true);
  let resultsOpen = $state(false);
  let phoneTab = '';
  $effect(() => {
    const uid = String(tab.uid);
    if (!viewport.navDrawer) { phoneTab = ''; return; }
    if (phoneTab !== uid || tab.running || planShown || !output) {
      phoneTab = uid;
      editorOpen = !output;
      resultsOpen = output;
    }
  });
  // Scroll only the tab rail. scrollIntoView also moves outer panes when
  // the keyboard is up and the selected tab sits outside the visual viewport.
  $effect(() => {
    const id = tab.uid;
    const root = rootEl;
    if (!root) return;
    void tick().then(() => {
      if (id !== tab.uid || !root.isConnected) return;
      const rail = root.querySelector('.qe-tabs');
      const current = rail?.querySelector('.qe-tab.active');
      if (!rail || !current) return;
      const box = rail.getBoundingClientRect(), item = current.getBoundingClientRect();
      if (item.right > box.right) rail.scrollLeft += item.right - box.right;
      else if (item.left < box.left) rail.scrollLeft -= box.left - item.left;
    });
  });
  // A first Explain is itself the output. The idle grid's empty-state sizing
  // must not compete with it; real rows/errors/loading still share the pane.
  const planOnly = $derived(planShown && !tab.result && !tab.error && !tab.running);
  // ── Keyboard shortcuts (active only while the DB query view owns focus) ───────
  // Registered on window but gated to fire only when focus is inside this editor
  // (or nowhere), so they never hijack another module's inputs. The component is
  // mounted only on the Query tab, so the listener is naturally scoped to it.
  let rootEl = $state<HTMLElement | null>(null);
  // The global key map (lib/keys.ts) now matches modifiers exactly, so ⌥⌘/⇧⌘
  // augmented chords don't collide with the plain-⌘ session actions (⌘T/⌘W/⌘F).
  // ⌃Tab stays the app-global session cycler; query-tab nav uses ⌥⌘→/←.
  const SHORTCUTS: { keys: string; label: string }[] = [
    { keys: '⌘↵', label: 'Run selection / statement / script' },
    { keys: '⇧⌘↵', label: 'Run all statements' },
    { keys: '⌥⌘E', label: 'Query plan (EXPLAIN)' },
    { keys: '⇧⌘E', label: 'Expand / restore editor' },
    { keys: '⌘S', label: 'Save query' },
    { keys: '⇧⌘S', label: 'Save query as new…' },
    { keys: '⇧⌘F', label: 'Format' },
    { keys: '⇧⌘V', label: 'Cycle results view (Grid → Record → JSON)' },
    { keys: 'Esc', label: 'Cancel running query' },
    { keys: '⌥⌘→ / ⌥⌘←', label: 'Next / previous query tab' },
    { keys: '⌥⌘T', label: 'New query tab' },
    { keys: '⌥⌘W', label: 'Close query tab' },
    { keys: '⇧⌥⌘W', label: 'Reopen closed tab' },
    { keys: '⌥⌘V', label: 'Paste from Otto clipboard history' },
  ];
  function switchRelative(dir: 1 | -1): void {
    const n = database.tabs.length;
    if (n < 2) return;
    const cur = database.activeTab;
    database.switchTab(dir === 1 ? (cur + 1) % n : (cur - 1 + n) % n);
  }
  function handleShortcut(e: KeyboardEvent): void {
    const cmd = e.metaKey || e.ctrlKey; // ⌘ on macOS, Ctrl elsewhere
    // Letter chords match on e.code (physical key) so macOS Option-key character
    // composition (⌥T → "†") doesn't defeat them.
    // Esc — cancel a running query (or close the shortcuts popover). When the
    // editor's completion popup is open, Esc belongs to IT (close the popup) —
    // let CodeMirror handle it instead of killing the running query.
    if (e.key === 'Escape') {
      const completionOpen = !!rootEl?.querySelector('.cm-tooltip-autocomplete');
      if (shortcutsOpen && !completionOpen) {
        e.preventDefault();
        shortcutsOpen = false;
        kbdWrapEl?.querySelector<HTMLElement>('button')?.focus();
      } else if (tab.running && !completionOpen) {
        e.preventDefault();
        database.abortQuery(undefined, { report: true });
      }
      return;
    }
    // ⇧⌘↵ — run the whole buffer as a batch (⌘↵ alone = editor's run-current).
    if (cmd && e.shiftKey && !e.altKey && e.key === 'Enter') {
      e.preventDefault();
      if (!tab.running && database.selectedConnId) runAll();
      return;
    }
    // ⌘S saves linked saved query in place; unlinked ⌘S or ⇧⌘S opens the Save bar.
    if (cmd && !e.altKey && e.code === 'KeyS' && !(database.livePendingEdits > 0 && document.activeElement?.closest('[data-grid-frame]'))) { // in the grid with edits, GridView reviews them (C-291)
      e.preventDefault();
      if (!canEdit || !hasStatement) return;
      if (!e.shiftKey && savedLinked) void saveInPlace(); else void openSave();
      return;
    }
    // ⇧⌘F — format (⌘F alone stays the app-global find). A mongosh SCRIPT is
    // real JavaScript — the structural formatter collapses its newlines, which
    // breaks ASI statement boundaries — so Format is gated off for scripts.
    if (cmd && e.shiftKey && !e.altKey && e.code === 'KeyF') {
      e.preventDefault();
      if (database.queryLanguage !== 'redis' && !isScriptNow() && hasStatement && !tab.running) formatNow();
      return;
    }
    // ⌘B (hide / show the tables pane) is the shell's, for every list pane.
    // ⇧⌘E — maximize the editor over the results pane (and back).
    if (cmd && e.shiftKey && !e.altKey && e.code === 'KeyE') {
      e.preventDefault();
      toggleMaxEditor();
      return;
    }
    // ⌥⌘E — show query plan (EXPLAIN).
    if (cmd && e.altKey && !e.shiftKey && e.code === 'KeyE') {
      e.preventDefault();
      if (database.capabilities?.explain !== false && hasStatement && !tab.running) void database.runs.explainPlan({ statement: currentStatement() });
      return;
    }
    // ⇧⌘V — cycle the results view Grid → Record → JSON (stored as the tab's
    // explicit pick). Inside the SQL editor the chord stays the browser's
    // paste-and-match-style, so it's left alone there.
    if (cmd && e.shiftKey && !e.altKey && e.code === 'KeyV') {
      if ((e.target as HTMLElement)?.closest?.('.cm-editor')) return;
      e.preventDefault();
      database.cycleViewMode(viewMode);
      return;
    }
    // ⌥⌘V — paste from the clipboard ring (copies made in Otto) at the cursor.
    if (cmd && e.altKey && !e.shiftKey && e.code === 'KeyV') {
      e.preventDefault();
      void openClipPicker();
      return;
    }
    // ⌥⌘T new query tab / ⌥⌘W close query tab (⌘T/⌘W stay session actions).
    if (e.metaKey && e.altKey && e.code === 'KeyT') {
      e.preventDefault();
      database.newTab();
      return;
    }
    if (e.metaKey && e.altKey && !e.shiftKey && e.code === 'KeyW') {
      e.preventDefault();
      if (database.tabs.length > 1) void closeTabAt(database.activeTab);
      return;
    }
    // ⇧⌥⌘W — reopen the most recently closed query tab.
    if (e.metaKey && e.altKey && e.shiftKey && e.code === 'KeyW') {
      e.preventDefault();
      reopenClosedTab();
      return;
    }
    // ⌥⌘→ / ⌥⌘← — switch query tabs (⌃Tab is the app-global session cycler).
    if (e.metaKey && e.altKey && e.key === 'ArrowRight') {
      e.preventDefault();
      switchRelative(1);
      return;
    }
    if (e.metaKey && e.altKey && e.key === 'ArrowLeft') {
      e.preventDefault();
      switchRelative(-1);
    }
  }
  $effect(() => {
    const onKey = (e: KeyboardEvent): void => {
      const ae = document.activeElement;
      // Only when the DB query view owns focus (or nothing else does) — never
      // steal keys destined for another pane's inputs.
      if (rootEl && ae && ae !== document.body && !rootEl.contains(ae)) return;
      handleShortcut(e);
      // When we handled it, stop the event so shell-level bindings (e.g. Ctrl+Tab)
      // don't ALSO fire. Capture phase + stopPropagation makes the DB view win
      // while it's focused.
      if (e.defaultPrevented) e.stopPropagation();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  });
  // ── Shortcuts popover (⌨) ─────────────────────────────────────────────────────
  let shortcutsOpen = $state(false);
  let kbdWrapEl = $state<HTMLElement | null>(null);
  let kbdPopEl = $state<HTMLElement | null>(null);
  $effect(() => {
    if (!shortcutsOpen) return;
    const onDown = (e: PointerEvent): void => {
      if (kbdWrapEl && !kbdWrapEl.contains(e.target as Node)) shortcutsOpen = false;
    };
    // Esc closes it from anywhere (the editor's own Esc handler only sees keys
    // typed in the editor) and hands focus back to the ⌨ button.
    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      e.preventDefault();
      shortcutsOpen = false;
      kbdWrapEl?.querySelector<HTMLElement>('button')?.focus();
    };
    window.addEventListener('pointerdown', onDown, true);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('keydown', onKey);
    };
  });
  // Clamp the popover into the viewport (both X and Y, flipping upward when
  // short windows leave little room below) and re-clamp on resize.
  $effect(() => {
    const el = kbdPopEl;
    if (!shortcutsOpen || !el) return;
    const clamp = (): void => {
      el.style.transform = '';
      const pad = 8, vw = window.innerWidth, vh = window.innerHeight;
      el.style.maxWidth = `${Math.max(160, vw - pad * 2)}px`;
      const base = el.getBoundingClientRect();
      const below = vh - base.top - pad;
      let dx = 0, dy = 0, availH = Math.max(40, vh - pad * 2);
      if (below < 140 && base.top > below) {
        const maxH = Math.max(40, Math.min(availH, Math.max(40, base.top - pad * 2)));
        el.style.maxHeight = `${maxH}px`;
        const h = Math.min(el.scrollHeight, maxH);
        dy = Math.max(pad - base.top, -(h + (kbdWrapEl?.offsetHeight ?? 24) + 12));
      } else {
        el.style.maxHeight = `${Math.max(40, Math.min(availH, Math.max(40, below)))}px`;
      }
      const r = el.getBoundingClientRect();
      if (r.right > vw - pad) dx = vw - pad - r.right;
      if (r.left + dx < pad) dx = pad - r.left;
      if (r.bottom + dy > vh - pad) dy -= (r.bottom + dy) - (vh - pad);
      if (r.top + dy < pad) dy = pad - r.top;
      if (dx !== 0 || dy !== 0) el.style.transform = `translate(${dx}px, ${dy}px)`;
    };
    clamp();
    window.addEventListener('resize', clamp);
    return () => window.removeEventListener('resize', clamp);
  });
</script>
{#if pgWorkspace && pgWorkspace.target.current() && !tab.mask}
  <LazyMount lazy={PgWorkspaceLazy} what="the PostgreSQL editor" quiet onerror={() => (pgWorkspace = null)}
    props={{ mode: pgWorkspace.mode, initial: pgWorkspace.initial, onclose: () => (pgWorkspace = null) }} />
{/if}
<div class="query-editor" bind:this={rootEl}>
  <div class="qe-tabs scroll-thin" class:single={database.tabs.length === 1} style:--columns={database.tabs.length}>
    <div class="qe-tablist" role="tablist" aria-label="Query tabs"><!-- ui-guards: allow — closable document tabs with drag and rename -->
    {#each database.tabs as t, i (t.id)}
      {@const pendingEdits = pendingEditsFor(t)}
      <div use:rowMenu
        class="qe-tab" class:renaming={renaming === i} class:closable={database.tabs.length > 1 && !t.pinned}
        class:active={i === database.activeTab}
        class:agent={!!t.agent}
        class:dirty={isSavedDirty(t) || pendingEdits > 0}
        data-db-tab-id={t.id} {...tabDrag(i, (from, to) => moveTab(database, from, to))} draggable={renaming !== i}
        role="presentation"
        onclick={() => database.switchTab(i)}
        onmousedown={(e) => { if (e.button === 1) e.preventDefault(); }}
        onauxclick={(e) => {
          if (e.button === 1 && database.tabs.length > 1 && !t.pinned) {
            e.preventDefault();
            void closeTabAt(i);
          }
        }}
        ondblclick={() => startRename(i, t)}
        oncontextmenu={(e) => tabMenu(e, i, t)}
      >
          <button
            class="qe-tab-main"
            role="tab"
            tabindex={i === database.activeTab ? 0 : -1}
            aria-selected={i === database.activeTab}
            aria-keyshortcuts={database.tabs.length > 1 && !t.pinned ? 'Delete Backspace' : undefined}
            onkeydown={(e) => {
              if (e.metaKey || e.ctrlKey || e.altKey) return;
              // Delete / Backspace closes the focused tab (as TabBar does);
              // a pinned or last tab has no close, so the keys do nothing.
              if (e.key === 'Delete' || e.key === 'Backspace') {
                if (database.tabs.length > 1 && !t.pinned) {
                  e.preventDefault();
                  const bar = e.currentTarget.closest('[role="tablist"]');
                  void closeTabAt(i).then(() =>
                    queueMicrotask(() => bar?.querySelectorAll<HTMLElement>('[role="tab"]')[database.activeTab]?.focus()),
                  );
                }
                return;
              }
              let next = i;
              const forward = getComputedStyle(e.currentTarget).direction === 'rtl' ? 'ArrowLeft' : 'ArrowRight';
              if (e.key === forward) next = (i + 1) % database.tabs.length;
              else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') next = (i - 1 + database.tabs.length) % database.tabs.length;
              else if (e.key === 'Home') next = 0;
              else if (e.key === 'End') next = database.tabs.length - 1;
              if (next !== i) {
                e.preventDefault();
                database.switchTab(next);
                const bar = e.currentTarget.closest('[role="tablist"]');
                queueMicrotask(() => bar?.querySelectorAll<HTMLElement>('[role="tab"]')[next]?.focus());
              }
            }}
          >
            {#if t.pinned}
              <span class="qe-tab-pin" title="Pinned"><Icon name="pin" size={12} /></span>
            {/if}
            {#if t.agent}
              <!-- Opened by an agent session over UI control: always attributed. -->
              <span class="qe-tab-agent" title="Opened by {t.agent.label}" aria-label="Opened by {t.agent.label}">
                <Icon name="sparkle" size={12} />
              </span>
            {/if}
            <span class="qe-tab-label">{tabLabel(t, i)}</span>
            {#if pendingEdits > 0}
              <span class="qe-tab-edits" title="{pendingEdits} pending cell {pendingEdits === 1 ? 'edit' : 'edits'}">{pendingEdits}</span>
            {/if}
            {#if t.running}<span class="qe-tab-dot running" title="Running"></span>
            {:else if t.error}<span class="qe-tab-dot error" title="Error"></span>
            {:else if isSavedDirty(t)}<span class="qe-tab-dot dirty" title="Unsaved changes — ⌘S to update saved query" aria-label="Unsaved changes"></span>{/if}
          </button>
      </div>
    {/each}
    </div>
    <!-- Only tabs belong in a tablist. Their controls share the same grid columns. -->
    {#each database.tabs as t, i (t.id)}
      <div class="qe-tab-actions" style:grid-column={i+1}>
        {#if renaming === i}
          <input dir="ltr" aria-label="Rename query tab"
            class="qe-tab-rename mono"
            bind:value={renameText}
            use:focusOnMount
            onclick={(e) => e.stopPropagation()}
            ondblclick={(e) => e.stopPropagation()}
            onblur={() => commitRename(t)}
            onkeydown={(e) => {
              e.stopPropagation();
              if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) commitRename(t);
              else if (e.key === 'Escape') renaming = null;
            }}
          />
        {:else if database.tabs.length > 1 && !t.pinned}
          <button class="qe-tab-close" title="Close tab" aria-label="Close {tabLabel(t, i)}"
            tabindex={i === database.activeTab ? 0 : -1} onclick={() => void closeTabAt(i)}>
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
    {/each}
    <button class="qe-tab-new" title="New query tab" aria-label="New query tab" onclick={() => database.newTab()}>
      <Icon name="plus" size={12} />
    </button>
  </div>
  {#if shortcutsOpen}
    <!-- Opened from the header's ⋯ (Keyboard shortcuts): a reference card,
         not a menu, pinned to the editor's top end. -->
    <div class="qe-kbd" bind:this={kbdWrapEl}>
      <div class="qe-kbd-pop" role="dialog" aria-labelledby="qe-kbd-title" bind:this={kbdPopEl}>
        <h3 class="qe-kbd-title" id="qe-kbd-title">Keyboard shortcuts</h3>
        {#each SHORTCUTS as s (s.label)}
          <div class="qe-kbd-row">
            <span class="qe-kbd-label">{s.label}</span>
            <kbd class="qe-kbd-keys">{s.keys}</kbd>
          </div>
        {/each}
      </div>
    </div>
  {/if}
  {#if queryVars.length > 0}
    <div class="qe-vars" bind:this={varsBarEl}>
      <Icon name="tag" size={12} />
      <span class="qe-vars-label">Variables</span>
      {#each queryVars as name (name)}
        {@const spec = tab.vars[name] ?? defaultVarSpec()}
        <div class="qe-var">
          <span class="qe-var-name mono">{name}</span>
          <input dir="auto" aria-label={`Value for ${name}`} disabled={spec.skip} class="input qe-var-input"
            value={spec.value}
            placeholder={spec.type === 'number' ? '123' : 'value'}
            spellcheck="false"
            oninput={(e) =>
              database.setVar(name, { value: (e.currentTarget as HTMLInputElement).value })}
            onkeydown={(e) => {
              if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) run();
            }}
          />
          <select
            class="input qe-var-type" disabled={spec.skip}
            value={spec.type}
            title="How to substitute this variable: string (quoted), number (raw), or raw (verbatim)"
            onchange={(e) =>
              database.setVar(name, {
                type: (e.currentTarget as HTMLSelectElement).value as VarSpec['type'],
              })}
          >
            <option value="string">string</option>
            <option value="number">number</option>
            <option value="raw">raw</option>
          </select>
          {#if spec.type === 'string' && !spec.skip}
            <label class="qe-var-esc" title="Escape quotes inside the value">
              <input
                type="checkbox"
                checked={spec.escape}
                onchange={(e) =>
                  database.setVar(name, { escape: (e.currentTarget as HTMLInputElement).checked })}
              />
              esc
            </label>
          {/if}
          <label class="qe-var-esc" title="Not a variable: leave it in the query as written"><input type="checkbox" checked={!!spec.skip} onchange={(e) => database.setVar(name, { skip: (e.currentTarget as HTMLInputElement).checked })} />skip</label>
        </div>
      {/each}
      <div class="qe-vars-actions">
        <button type="button" class="btn small ghost" onclick={copyRenderedSql} title="Copy the query with variable values substituted">
          <Icon name="copy" size={12} /> Copy rendered SQL
        </button>
        <button type="button" class="btn small ghost" onclick={clearVars} title="Clear all variable values">
          Clear
        </button>
      </div>
    </div>
  {/if}
  {#if isMongoshScript}
    <div class="qe-script" class:missing={mongoshInfo?.available === false || mongoshProbeError !== null} data-testid="mongosh-script-bar">
      <Icon name="zap" size={12} />
      <span>
        mongosh script detected — Run executes the WHOLE file through the real
        <code class="mono">mongosh</code> CLI against this connection (counts as a write).
        Select a region first to run only that part.
      </span>
      {#if mongoshProbeError !== null}
        <span class="qe-script-state warn">Couldn’t check for mongosh: {mongoshProbeError}</span>
      {:else if mongoshInfo === null}
        <span class="qe-script-state dim">checking for mongosh…</span>
      {:else if mongoshInfo.available}
        <span class="qe-script-state ok" title="The daemon found the mongosh CLI on its PATH">
          ✓ {mongoshInfo.version ?? 'mongosh found'}
        </span>
      {:else}
        <span class="qe-script-state warn">
          mongosh is not installed on the daemon’s PATH — <code class="mono">brew install mongosh</code>, then retry.
        </span>
      {/if}
      {#if mongoshProbeError !== null || (mongoshInfo !== null && !mongoshInfo.available)}
        <button
          class="qe-script-retry"
          onclick={() => void probeMongosh()}
          title="Probe the daemon for the mongosh CLI again"
        >
          <Icon name="refresh" size={12} /> Check again
        </button>
      {/if}
    </div>
  {/if}
  {#if saving === tab}
    <div class="save-bar">
      <input dir="auto" aria-label="Query name"
        class="input grow"
        placeholder={savedLinked ? 'Name (blank = keep current)' : 'Name, e.g. reports/daily or snippets/sel'}
        bind:value={saveName}
        use:focusOnMount
        onkeydown={(e) => {
          if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) confirmSave();
          else if (e.key === 'Escape') saving = null;
        }}
      />
      <button class="btn small primary" onclick={confirmSave} disabled={savePending || (!savedLinked && !saveName.trim())}>
        {savePending ? 'Saving…' : savedLinked ? 'Update' : 'Save'}
      </button>
      {#if savedLinked}
        <button class="btn small" onclick={confirmSaveAsNew} disabled={savePending || !saveName.trim()} title="Create a new saved query instead of updating">
          Save as new
        </button>
      {/if}
      <button class="btn small" onclick={() => (saving = null)}>Cancel</button>
    </div>
  {/if}
  {#if viewport.navDrawer && output}
    <div class="desk-modes" role="group" aria-label="Query panes">
      <button class="qe-acc-head" onclick={() => { editorOpen = !editorOpen; if (!editorOpen) resultsOpen = true; }}
        aria-expanded={editorOpen} aria-label={editorOpen ? 'Fold the editor' : 'Edit the query'}>
        <Icon name="edit" size={14} /> Editor
      </button>
      <button class="qe-acc-head" onclick={() => { resultsOpen = !resultsOpen; if (!resultsOpen) editorOpen = true; }}
        aria-expanded={resultsOpen}>
        {planOnly ? 'Plan' : 'Results'}
        {@render resultSummary()}
      </button>
    </div>
  {/if}
  {#snippet resultSummary()}
    {#if tab.running}<span class="qe-acc-count">Running…</span>
    {:else if tab.error}<span class="qe-acc-count err">Error</span>
    {:else if tab.result}<span class="qe-acc-count">{plural(tab.result.stats.row_count, 'row')} · {tab.result.stats.duration_ms} ms</span>{/if}
  {/snippet}
  <div class="qe-edit" class:writing={viewport.navDrawer && !resultsOpen} class:visual class:qe-collapsed={viewport.navDrawer && !editorOpen} style="height: {Math.max(editorH, minEditorH)}px" bind:this={editHostEl} onmousedowncapture={openTableAtPoint}>
    {#if visual}{#key tab.uid}<LazyMount lazy={QueryBuilderLazy} what="the visual builder" variant="panel" props={{ tab, onsql: () => database.setTabMode('sql') }} />{/key}{/if}
    <!-- Kept mounted (hidden) in Visual mode, so ⌘Z in SQL mode reaches the builder's text. -->
    <div class="qe-cm" hidden={visual}>
    <CodeEditor
      path={editorPath}
      content={tab.statement}
      root={ws.current?.root_path ?? ''}
      language={lang}
      readOnly={false}
      minimal={true}
      findOwner={true}
      wrap={wrapLines}
      keepStates={true}
      historyKey={historyKeyFor}
      oncopy={(text) => {
        if (!tab.mask) clipHistory.record(text, 'Editor');
      }}
      bind:this={codeEditor}
      {sqlDialect}
      placeholder={(lang === 'redis' ? 'Write a command' : 'Write a query') + (isTouchFirst() ? '' : ' — ⌘↵ to run')}
      completionSource={database.selectedConnId ? completionSource : null} hover={tableHover}
      autoTriggerGate={(s, pos) => !inInertNode(s, pos)}
      onchange={(v) => database.setStatement(v)}
      onsubmit={run}
      onselect={(s) => { editorSel = s; hasSelection = s.text.trim().length > 0; }} {runMark}
    />
    </div>
  </div>
  <!-- A focusable separator is the ARIA window-splitter widget (paneResizer adds ↑/↓, Home/End). -->
  <div
    class="qe-splitter"
    class:resizing
    role="separator"
    aria-orientation="horizontal"
    aria-label="Resize editor and results"
    title="Drag or use ↑/↓ to resize · double-click or Enter to expand"
    onpointerdown={startResize}
    ondblclick={toggleExpand}
    use:paneResizer={{ value: editorH, min: minEditorH, max: maxEditorH(), orientation: 'horizontal', onChange: setEditorH, onReset: toggleExpand, text: (v) => `Editor ${Math.round(v)} pixels tall` }}
  >
    <span class="desk-label">{planOnly ? 'Plan' : 'Results'} {@render resultSummary()}</span>
    <span class="qe-grip"></span>
    <span class="resize-label">Resize</span>
  </div>
  <div class="qe-results" class:qe-collapsed={viewport.navDrawer && !resultsOpen}>
    {#if planShown && database.queryPlan}
      <div class="qe-plan" class:standalone={planOnly}>
        <LazyMount lazy={PlanViewLazy} what="the query plan" variant="panel" props={{ plan: database.queryPlan, onclose: () => database.closePlan() }} />
      </div>
    {/if}
    <!-- `statement` is the one that PRODUCED what is on screen — the rows (ran_statement)
         or the error (err_statement) — never the live buffer: the grid, ErrorPanel and "Ask
         AI to fix" describe what RAN (the buffer re-ran the grid's effects per keystroke). -->
    {#if !planOnly}
      {#if tab.stopNotice}
        <div class="run-notice">{tab.stopNotice.message}
          <button class="btn small ghost" onclick={() => (tab.stopNotice = undefined)}>Dismiss</button>
        </div>
      {:else if tab.running && !tab.mask && tab.pending?.sql && tab.pending.sql !== tab.statement}
        <details class="run-notice"><summary>Running a different query revision</summary><code dir="ltr">{tab.pending.sql}</code></details>
      {/if}
      <TxSessionNotice statement={tab.error ? tab.err_statement : tab.ran_statement} engine={database.capabilities?.engine} bufferCount={stmtCount} running={tab.running} onrunall={runAll} />
      <ResultsGrid
        result={tab.result}
        error={tab.error}
        statement={(tab.error ? tab.err_statement : tab.ran_statement) ?? undefined}
        connectionId={database.selectedConnId}
        ranNode={tab.ran_node}
        running={tab.running}
        startedAt={tab.pending?.startedAt ?? null}
        tabKey={tab.uid}
        offset={tab.offset}
        {viewMode}
        {viewReason}
        tabPick={tab.viewMode ?? null}
        onviewmode={(m) => database.setViewMode(m)} onrevealline={(l) => codeEditor?.goToLine(l)}
      />
    {/if}
  </div>
</div>
{#if multiRun}
  <LazyMount lazy={MultiRunLazy} what="Run on…" quiet onerror={() => (multiRun = null)} props={{ statement: multiRun.statement, onclose: () => (multiRun = null) }} />
{/if}
{#if varsPrompt}
  <LazyMount
    lazy={VarsPromptLazy}
    what="the variables prompt"
    quiet
    onerror={() => (varsPrompt = null)}
    props={{
      names: varsPrompt.names,
      destination: varsPrompt.target.label,
      changed: !varsPrompt.target.current(),
      vars: tab.vars,
      onsubmit: (vals: Record<string, VarSpec>) => {
        const prompt = varsPrompt!;
        varsPrompt = null;
        if (!prompt.target.current()) return void prompt.target.onChanged();
        for (const [n, spec] of Object.entries(vals)) database.setVar(n, spec);
        execBase(prompt.base);
      },
      oncancel: () => (varsPrompt = null),
    }}
  />
{/if}
<style>
  .run-notice { padding: 4px 8px; font-size: var(--fs-s); background: var(--info-soft); max-height: 18dvh; overflow: auto; overflow-wrap: anywhere; }
  .run-notice code { white-space: pre-wrap; }
  .query-editor {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    /* Shrink with the (narrow tablet) main pane rather than forcing intrinsic
       width, so the wrapping toolbar/tab strips stay inside the viewport. */
    min-width: 0;
    /* The toolbar adapts to the PANE width (a docked explorer is narrower
       than the window). */
    container: qe / inline-size;
  }
  /* Chrome rows (query tabs, toolbar, vars/script bars, splitter) keep their
     natural height; only the editor yields. Its height is a remembered px value
     that can exceed a short pane (a prod banner + a wrapped toolbar), and the
     tab strip — an overflow-x scroller, so its min-height is 0 — used to be the
     one squashed to a sliver instead. */
  .query-editor > :global(*) {
    flex-shrink: 0;
  }
  .query-editor > .qe-edit {
    flex-shrink: 1;
  }
  .qe-tabs {
    display: grid;
    grid-template-columns: repeat(var(--columns), max-content) max-content;
    align-items: stretch;
    gap: 2px;
    margin-bottom: 0;
    overflow-x: auto;
    padding-bottom: 1px;
    border-bottom: 1px solid var(--border);
  }
  .qe-tablist { display: grid; grid-template-columns: subgrid; grid-column: 1 / -2; grid-row: 1; }
  .qe-tab-actions { grid-row: 1; justify-self: end; align-self: center; margin-inline-end: 6px; }
  .qe-tab.closable { padding-inline-end: 24px; }
  .qe-tab.renaming { min-width: 146px; }
  .qe-tab.renaming .qe-tab-main { opacity: 0; }
  .qe-tab {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    height: 36px;
    max-width: 240px;
    padding-block: 0; padding-inline: 0 4px;
    border: 1px solid transparent;
    border-bottom: none;
    border-top-left-radius: var(--radius-s);
    border-top-right-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-size: var(--fs-s);
    cursor: pointer;
    white-space: nowrap;
    user-select: none;
    flex: 0 0 auto;
    transition: background var(--dur-fast), color var(--dur-fast);
  }
  /* The role=tab button: fills the tab (so a click on its middle hits it), and
     inherits the wrapper's look — the wrapper carries active / hover. */
  .qe-tab-main {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: 1 1 auto;
    min-width: 0;
    height: 100%;
    padding-block: 0; padding-inline: 10px 2px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }
  /* Inset: the strip scrolls (overflow-x), which would clip the global ring. */
  .qe-tab-main:focus-visible,
  .qe-tab-close:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .qe-tab:hover {
    background: var(--hover);
    color: var(--text);
  }
  .qe-tab.active {
    background: var(--accent-soft);
    box-shadow: inset 0 -2px var(--accent-solid);
    color: var(--accent-text);
    font-weight: 600;
  }
  .qe-tab-label {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .qe-tab-rename {
    height: 18px;
    width: 130px;
    padding: 0 4px;
    font-size: var(--fs-s);
    border: 1px solid var(--accent);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
  }
  .qe-tab-pin {
    display: inline-flex;
    color: var(--accent-text);
    flex: 0 0 auto;
    margin-inline-end: -2px;
  }
  .qe-tab-agent {
    display: inline-flex;
    align-items: center;
    padding: 1px 2px;
    border-radius: var(--radius-s);
    background: var(--accent-soft);
    color: var(--accent-text);
    flex: 0 0 auto;
  }
  .qe-tab-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    flex: 0 0 auto;
  }
  .qe-tab-dot.running {
    background: var(--accent);
    animation: otto-pulse 1.4s ease-in-out infinite;
  }
  @media (prefers-reduced-motion: reduce) {
    .qe-tab-dot.running { animation: none; }
  }
  .qe-tabs.single { padding-block: 0; min-height: 24px; }
  .qe-tab-dot.error { background: var(--status-exited); }
  .qe-tab-dot.dirty { background: var(--status-warn); }
  .qe-tab-edits {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-inline-size: 16px;
    padding: 0 var(--sp-1);
    border-radius: 999px;
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
    font-weight: 600;
    line-height: 1.4;
    font-variant-numeric: tabular-nums;
    flex: 0 0 auto;
  }
  .qe-vars-actions {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    margin-inline-start: auto;
  }
  .qe-tab-close {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 17px;
    height: 17px;
    border: none;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex: 0 0 auto;
    /* Full --text-dim, no opacity: a dimmed glyph fell below 3:1 in the light
       themes (WCAG 1.4.11), and touch has no hover to restore it. "Inactive"
       is carried by the missing hover background instead (as in TabBar). */
  }
  .qe-tab-close:hover {
    background: color-mix(in srgb, var(--status-exited) 22%, transparent);
    color: var(--danger);
  }
  .qe-tab-new {
    grid-column: -2; grid-row: 1;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 36px;
    height: 36px;
    border: 1px solid transparent;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    cursor: pointer;
    flex: 0 0 auto;
  }
  .qe-tab-new:hover {
    background: var(--hover);
    border-color: var(--border);
    color: var(--accent-text);
  }
  /* Too narrow for actions + settings on one row: the settings wrap to a
     second row that starts at the leading edge (a right-floated half row
     read as orphaned). */
  /* Query-level variables bar — shown only when the statement references
     :name / {name}. One labelled input per variable, values remembered per tab. */
  .qe-vars {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 0 0 8px;
    color: var(--text-dim);
  }
  /* Mongosh-script notice: what Run will do + whether the CLI exists. */
  .qe-script {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    margin-bottom: 8px;
    padding: 4px 10px;
    font-size: var(--fs-s);
    color: var(--text);
    border: 1px solid var(--accent-line);
    background: var(--accent-faint);
    border-radius: var(--radius-s);
  }
  .qe-script.missing {
    border-color: color-mix(in srgb, var(--status-warn) 50%, transparent);
    background: color-mix(in srgb, var(--status-warn) 10%, transparent);
  }
  .qe-script-state {
    font-size: var(--fs-xs);
  }
  .qe-script-state.ok {
    color: var(--success);
    font-weight: 600;
  }
  .qe-script-state.warn {
    color: var(--warning);
    font-weight: 600;
  }
  .qe-script-state.dim {
    color: var(--text-dim);
  }
  .qe-script-retry {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 1px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .qe-script-retry:hover {
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .qe-vars-label {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .qe-var {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    padding: 2px 6px;
  }
  .qe-var-name {
    font-size: var(--fs-s);
    color: var(--accent-text);
  }
  .qe-var-name::before {
    content: ':';
    opacity: 0.6;
  }
  .qe-var-input {
    height: 22px;
    width: 120px;
    font-size: var(--fs-s);
  }
  .qe-var-type {
    height: 22px;
    font-size: var(--fs-xs);
    padding: 0 2px;
  }
  .qe-var-esc {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
    cursor: pointer;
  }
  /* ⌨ shortcuts popover */
  .qe-kbd {
    position: absolute;
    top: 6px;
    inset-inline-end: 12px;
    z-index: var(--z-popover);
  }
  .qe-kbd-pop {
    position: relative;
    z-index: var(--z-popover);
    min-width: 220px;
    /* Never off-screen: the JS clamp below caps both sides against
       window.innerWidth/innerHeight (vh lies on iOS and in split panes);
       the list scrolls inside. */
    overflow-y: auto;
    padding: 8px;
    border: 1px solid var(--glass-border);
    border-radius: var(--radius-l);
    background: var(--surface);
    box-shadow: var(--glass-shadow);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .qe-kbd-title {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    margin: 0;
    padding: 2px 4px 4px;
  }
  .qe-kbd-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 2px 4px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .qe-kbd-keys {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 1px 6px;
    white-space: nowrap;
  }
  .save-bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 0 8px;
  }
  /* Give the dark editor's red SQL tokens enough contrast. */
  :global(html[data-scheme='dark']) .qe-edit :global(.cm-editor) { background-color: var(--surface); }
  .qe-edit {
    flex: 0 1 auto;
    min-height: 100px;
    /* Edge-to-edge: only a hairline separating it from the results below. The
       inset rounded box cost ~20px of writing space and made the editor read as
       a floating widget rather than the surface it is. */
    border: none;
    border-bottom: 1px solid var(--border);
    border-radius: 0;
    overflow: hidden;
  }
  .qe-cm { height: 100%; }
  /* Draggable divider between editor and results. */
  .qe-splitter {
    flex: 0 0 auto;
    height: 32px;
    padding-inline: var(--sp-3);
    background: var(--surface-2);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
    display: flex;
    align-items: center;
    justify-content: center;
    cursor: row-resize;
    touch-action: none;
  }
  .desk-label, .resize-label { flex: 1; min-inline-size: 0; white-space: nowrap; }
  .desk-label { font-weight: 600; }
  .resize-label { color: var(--text-dim); text-align: end; }
  .qe-acc-count { margin-inline-start: var(--sp-2); color: var(--text-dim); font-weight: 400; font-size: var(--fs-s); font-variant-numeric: tabular-nums; }
  .qe-acc-count.err { color: var(--danger); }
  @container qe (max-width: 440px) {
    .qe-splitter .qe-acc-count { display: none; }
  }
  .qe-grip {
    width: 40px;
    height: 3px;
    border-radius: 2px;
    background: var(--border);
    transition: background var(--dur-fast) ease-out;
  }
  .qe-splitter:focus-visible {
    outline: 2px solid var(--accent-text); outline-offset: -2px;
  }
  .qe-splitter:hover .qe-grip,
  .qe-splitter:focus-visible .qe-grip,
  .qe-splitter.resizing .qe-grip {
    background: var(--accent);
  }
  .qe-results {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  /* Query-plan panel sits above the grid, bounded so the results stay visible. */
  .qe-plan {
    flex: 0 1 auto;
    min-height: 0;
    max-height: 45%;
    display: flex;
    margin-bottom: 8px;
  }
  .qe-plan.standalone {
    flex: 1;
    max-height: none;
  }
  .grow {
    flex: 1;
  }
  .desk-modes { display: flex; gap: var(--sp-1); border-block-end: 1px solid var(--separator); }
  .qe-acc-head {
    flex: 1 0 auto; display: inline-flex; justify-content: center; align-items: center;
    min-block-size: 44px; padding-inline: var(--sp-2); gap: var(--sp-1);
    color: var(--text-dim); background: transparent; border: none; font-size: var(--fs-m);
  }
  .qe-acc-head[aria-expanded='true'] {
    color: var(--accent-text); background: var(--accent-soft); font-weight: 600;
  }
  .qe-edit.writing { flex: 1; }
  .qe-collapsed { display: none !important; }
  @media (max-width: 1024px), (pointer: coarse) {
    .qe-tab, .qe-tab-new, .qe-tab-close { height: 44px; min-width: 44px; font-size: var(--fs-m); }
    .qe-tab { max-width: 60vw; }
    .qe-tab.closable { padding-inline-end: 44px; }
    .qe-tab-actions { margin-inline-end: 0; }
    .qe-tabs { scrollbar-width: none; }
    .qe-tabs::-webkit-scrollbar { display: none; }
    .qe-edit :global(.cm-content) { font-size: max(16px, var(--fs-l)); }
  }
  @media (max-width: 640px), (max-width: 1024px) and (max-height: 500px) and (pointer: coarse) {
    .qe-edit:not(.writing) { height: clamp(100px, 25dvh, 220px) !important; }
    .qe-edit.visual { height: 70vh !important; }
    .qe-splitter { display: none; }
    .qe-results { min-height: 180px; }
  }
</style>
