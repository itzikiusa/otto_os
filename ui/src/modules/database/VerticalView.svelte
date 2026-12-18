<script lang="ts">
  // Vertical result view: one bordered block per record, `field: value` rows
  // (like Postgres `\x` / ClickHouse FORMAT Vertical) — with sub-documents as
  // NESTED rows (VerticalTree) instead of a collapsed blob. Not virtualized —
  // rows arrive already batched (`objRows`) and grow on demand via `onshowmore`.
  //
  // Expansion: every record is planned against the shared `expansion` state
  // (node budget, sticky per-path toggles, Expand/Collapse all) so opening
  // `meta.brand_id` in record 1 opens it in every record. Editing: the field
  // rows double-click into the typed inline editor and right-click into the
  // field menu (Set null / Delete / Rename / Add field…); the record menu (⋯)
  // adds whole-record actions (Insert document, Copy / Export JSON, Compare,
  // Replace via the JSON editor). Everything writes through `flow` → the
  // pending bar → the review modal; nothing here runs a statement.
  //
  // Keyboard: each record's fields are one role="tree" with a roving tabindex
  // (`treeNav`): ↑/↓ move between rows, Home/End jump, → into an open
  // container, ← to the parent; the row itself handles Enter/F2 (edit), →/←
  // (open/close) and ⇧F10 (field menu) — see VerticalTree.
  //
  // ⌘F searches inside closed branches and undrawn records too (json-find.ts).
  import { onMount, tick, untrack } from 'svelte';
  import { SvelteMap, SvelteSet } from 'svelte/reactivity';
  import Icon from '../../lib/components/Icon.svelte';
  import { registerFindProvider } from '../../lib/findProviders';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import VerticalTree from './VerticalTree.svelte';
  import type { QueryResult, DbEngine } from '../../lib/api/types';
  import type { EditFlow } from './EditFlow.svelte';
  import type { FieldCtx } from './edit-types';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import {
    CHUNK,
    estimateNodes,
    newExpansionState,
    planExpansion,
    setExpansionMode,
    type ExpansionState,
  } from '../../lib/jsonTree/expansion-plan';
  import { altBatchSize, cellStr, copyWithToast, isComplex, prettyJson, SET_EMPTY, SET_NULL, VERTICAL_FIELD_STEP } from './results-format';
  import { LineIndex, revealSteps, type FindTop, type RevealState } from '../../lib/jsonTree/json-find';

  interface Props {
    result: QueryResult;
    /** Filtered/sorted rows as objects, capped; `idx` is the ORIGINAL liveRows index. */
    objRows: { obj: Record<string, unknown>; idx: number }[];
    /** Column names with duplicates disambiguated (`name (2)`, …). */
    uniqueColNames: string[];
    engine: DbEngine | null;
    flow: EditFlow;
    mini: boolean;
    /** Records still drawable below the current batch (excludes the hard-capped tail). */
    altRemaining: number;
    viewTruncated: boolean;
    viewCap: number;
    /** Total rows in the view (the "Showing first N of M rows" note). */
    totalRows: number;
    onshowmore: () => void;
    oncopyall?: () => void;
    /** Shared nested-document expansion state (ResultsGrid's `$state`); a
     *  local one is used when absent so the view works standalone. */
    expansion?: ExpansionState;
    /** "Compare two records" request from a record header (mounted by ResultsGrid). */
    oncompare?: (left: number, right: number) => void;
    /** Every record the view may draw (≤ the view cap; `objRows` is its drawn
     *  head) so ⌘F finds matches past the batch. Falls back to `objRows`. */
    findRows?: Record<string, unknown>[];
  }
  let {
    result,
    objRows,
    uniqueColNames,
    engine,
    flow,
    mini,
    altRemaining,
    viewTruncated,
    viewCap,
    totalRows,
    onshowmore,
    oncopyall,
    expansion,
    oncompare,
    findRows,
  }: Props = $props();

  // Keep source indexes for editing, keyboard navigation and selection.
  // On a phone, put identifiers and state ahead of long free-text fields.
  const fields = $derived.by(() => {
    const indexes = result.columns.map((_, i) => i);
    if (!viewport.isPhone) return indexes;
    const rank = (i: number) => {
      const name = result.columns[i].name;
      return /^(?:_?id|key)$/i.test(name) ? 0 : /^(?:status|state)$/i.test(name) ? 1 : 2;
    };
    return indexes.sort((a, b) => rank(a) - rank(b));
  });
  onMount(() => {
    // Wait for the lazy panel to take its final height before aligning the
    // selected record. Keep the page and any parent panes at their offsets.
    const frame = requestAnimationFrame(() => {
      viewEl?.querySelector<HTMLElement>('.vrec.selected .vrec-head')?.scrollIntoView({ block: 'start', inline: 'nearest' });
    });
    return () => cancelAnimationFrame(frame);
  });

  // ── Expansion plans ──────────────────────────────────────────────────────────
  const localExpansion = $state(newExpansionState());
  const exp = $derived(expansion ?? localExpansion);
  // One plan per drawn record; `version` is what a toggle bumps (the override
  // Map itself is edited in place). Cheap: a capped BFS per record.
  const plans = $derived.by<Set<string>[]>(() => {
    void exp.version;
    return objRows.map((r) => planExpansion(r.obj, exp));
  });
  const resettable = $derived.by(() => {
    void exp.version;
    return exp.mode !== 'budget' || exp.overrides.size > 0;
  });
  /** Expand-all warning threshold (rows the batch would draw). */
  const EXPAND_ALL_WARN = 20_000;
  function expandAll(): void {
    const total = objRows.reduce((n, r) => n + estimateNodes(r.obj, EXPAND_ALL_WARN), 0);
    if (total >= EXPAND_ALL_WARN) {
      toasts.info('Expanding everything', `${objRows.length} records with ~${total.toLocaleString()}+ fields — this can take a moment`);
    }
    setExpansionMode(exp, 'all');
  }
  /** Expand / Collapse / Reset also drop what a find revealed. */
  function setMode(mode: ExpansionState['mode']): void {
    reveals.clear();
    setExpansionMode(exp, mode);
  }

  // ── ⌘F over closed branches (json-find.ts) ──────────────────────────────────
  // Rows = every line of every findable record with everything open (stored
  // values — parked drafts aren't modelled); built on demand, cached per
  // record list until the find bar closes. Revealing one opens its path in
  // THAT record only (draws more records first when it sits past the batch).
  let viewEl = $state<HTMLElement | null>(null);
  // Keyed by the record's ORIGINAL row idx (not its draw position), so a sort
  // or filter leaves a reveal on the record it was made in.
  const reveals = new SvelteMap<number, RevealState>();
  $effect(() => {
    void result;
    untrack(() => reveals.clear());
  });
  function topsOf(obj: Record<string, unknown>): FindTop[] {
    return result.columns.map((c, vci): FindTop => [c.name, uniqueColNames[vci], obj[uniqueColNames[vci]]]);
  }
  let findCache: { src: unknown; idx: LineIndex } | null = null;
  function findIndex(): { recs: Record<string, unknown>[]; idx: LineIndex } {
    const recs = findRows ?? objRows.map((r) => r.obj);
    const src = findRows ?? objRows;
    if (findCache?.src !== src) findCache = { src, idx: new LineIndex(recs.length, (i) => topsOf(recs[i]), 'vertical') };
    return { recs, idx: findCache.idx };
  }
  async function revealLine(i: number): Promise<void> {
    const { recs, idx } = findIndex();
    const at = idx.locate(i);
    if (!at) return;
    if (at.rec >= objRows.length) {
      const batch = altBatchSize(result.columns.length);
      for (let n = objRows.length; n <= at.rec; n += batch) onshowmore();
      await tick();
    }
    const key = objRows[at.rec]?.idx;
    if (key === undefined) return;
    // The find index follows source columns, but the field cap follows display order.
    const position = fields.indexOf(at.line.top);
    if (position >= fieldLimit(key)) fieldCaps.set(key, (Math.floor(position / VERTICAL_FIELD_STEP) + 1) * VERTICAL_FIELD_STEP);
    let r = reveals.get(key);
    if (!r) {
      r = { opens: new SvelteSet(), shown: new SvelteMap(), strs: new SvelteSet() };
      reveals.set(key, r);
    }
    const steps = revealSteps(topsOf(recs[at.rec]), at.line, CHUNK, false);
    for (const p of steps.opens) r.opens.add(p);
    for (const [p, n] of steps.shown) if ((r.shown.get(p) ?? 0) < n) r.shown.set(p, n);
    if (at.line.long) r.strs.add(at.line.path);
    await tick();
  }
  function lineElement(i: number): Element | null {
    const at = findIndex().idx.locate(i);
    if (!at || !viewEl) return null;
    // A clipped string may hide the match: report it unmounted so it's revealed.
    if (at.line.long && !reveals.get(objRows[at.rec]?.idx ?? -1)?.strs.has(at.line.path)) return null;
    // `data-jcol`: duplicate column names (`SELECT a.id, b.id`) share a path.
    return viewEl.querySelector(
      `[data-jrec="${at.rec}"] [data-jcol="${at.line.top}"][data-jpath="${CSS.escape(at.line.path)}"]`,
    );
  }
  $effect(() =>
    registerFindProvider({
      root: () => viewEl,
      count: () => findIndex().idx.count(),
      text: (i) => findIndex().idx.text(i),
      lowered: true,
      release: () => (findCache = null),
      reveal: revealLine,
      rowElement: lineElement,
    }),
  );

  // ── Record helpers ───────────────────────────────────────────────────────────
  /** Value a top-level row renders: the column's parked cell draft when there
   *  is one (SQL nested edits live there; the grid's drafts too), else stored. */
  function columnValue(idx: number, vci: number, live: unknown): { value: unknown; draft: boolean } {
    const d = flow.pendingValue(idx, vci);
    if (d === undefined) return { value: live, draft: false };
    if (d === SET_NULL || d === '') return { value: null, draft: true };
    if (d === SET_EMPTY) return { value: '', draft: true };
    if (isComplex(live)) {
      try {
        return { value: JSON.parse(d), draft: true };
      } catch {
        /* a scalar draft over a complex value — shown as text */
      }
    }
    return { value: d, draft: true };
  }
  const columnNameSet = $derived(new Set(result.columns.map((c) => c.name)));
  /** New top-level fields parked as `$set` (phantom rows after the columns). */
  function phantomFields(idx: number): [string, unknown][] {
    return flow.pendingSetUnder(idx, '').filter(([k]) => !columnNameSet.has(k));
  }
  /** The record's `_id` (or 1-based position) for file names. */
  function recordId(obj: Record<string, unknown>, ri: number): string {
    const id = obj._id;
    if (id === undefined || id === null) return String(ri + 1);
    const s = cellStr(id);
    const m = s.match(/^ObjectId\("(.+)"\)$/);
    return (m ? m[1] : s).replace(/[^\w.-]+/g, '_').slice(0, 64);
  }
  // Local copy of ResultsGrid's `download()` (results-format.ts is not this
  // view's to extend) — flagged for the reviewer to fold into one helper.
  function download(text: string, name: string, mime: string): void {
    const blob = new Blob([text], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = name;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1500);
  }
  function exportRecord(obj: Record<string, unknown>, ri: number): void {
    const coll = flow.editTable ?? flow.copyTarget?.table ?? 'record';
    download(prettyJson(obj), `${coll}-${recordId(obj, ri)}.json`, 'application/json');
  }

  // ── Compare (max 2; the diff itself is ResultsGrid's RecordDiff) ────────────
  let comparePick = $state<number | null>(null);
  function pickCompare(idx: number): void {
    if (comparePick === null) {
      comparePick = idx;
      toasts.info('Compare', 'Pick a second record from its ⋯ menu');
      return;
    }
    const left = comparePick;
    comparePick = null;
    if (left !== idx) oncompare?.(left, idx);
  }
  // A new result invalidates the pick (indices shift).
  $effect(() => {
    void result;
    comparePick = null;
  });

  // ── Menus ────────────────────────────────────────────────────────────────────
  const canEdit = $derived(flow.editable && !flow.reviewSql);

  /** A field-name problem, shown INLINE under the prompt's field (the dialog
   *  stays open) — never a toast that fades while the field is unmarked. */
  function fieldNameError(name: string): string | null {
    return name.includes('.') || name.startsWith('$') ? 'Names can’t contain "." or start with "$".' : null;
  }
  async function addField(idx: number, colIdx: number, parentPath: string): Promise<void> {
    const name = (
      await confirmer.promptText(parentPath ? `New field under ${parentPath}` : 'New top-level field', {
        title: 'Add field',
        confirmLabel: 'Add',
        placeholder: 'field name',
        validate: fieldNameError,
      })
    )?.trim();
    if (!name) return;
    const path = parentPath ? `${parentPath}.${name}` : name;
    // Parked (as an empty string) so the row exists, then straight into its
    // editor — Escape there leaves the empty field, which Delete removes.
    flow.parkPath(idx, colIdx, path, { kind: 'string', raw: '' });
    flow.beginPathEdit(idx, colIdx, path);
  }
  async function renameField(ctx: FieldCtx): Promise<void> {
    const name = (
      await confirmer.promptText(`Rename ${ctx.path}`, {
        title: 'Rename field',
        confirmLabel: 'Rename',
        initial: ctx.label,
        validate: fieldNameError,
      })
    )?.trim();
    if (!name || name === ctx.label) return;
    const parent = ctx.path.includes('.') ? ctx.path.slice(0, ctx.path.lastIndexOf('.')) : '';
    flow.renamePath(ctx.rowIdx, ctx.colIdx, ctx.path, parent ? `${parent}.${name}` : name);
  }
  async function deleteField(ctx: FieldCtx): Promise<void> {
    const ok = await confirmer.ask(
      engine === 'mongodb'
        ? `Delete “${ctx.path}” from this document? ($unset — reviewed before it runs)`
        : `Delete “${ctx.path}” from this column’s JSON? (reviewed before it runs)`,
      { title: 'Delete field', confirmLabel: 'Delete', danger: true },
    );
    if (ok) flow.unsetPath(ctx.rowIdx, ctx.colIdx, ctx.path);
  }

  /** Delegated roving tabindex + arrow navigation over every record's `role="tree"`
   *  container (replaces per-record subtree MutationObservers with a single
   *  container-level listener pair). */
  function setTreeStop(tree: HTMLElement, el: HTMLElement): void {
    for (const i of tree.querySelectorAll<HTMLElement>('[role="treeitem"][tabindex="0"]')) {
      if (i !== el) i.tabIndex = -1;
    }
    el.tabIndex = 0;
  }

  let initializedTrees = new WeakSet<HTMLElement>();
  function ensureTreeStops(root: HTMLElement): void {
    for (const tree of root.querySelectorAll<HTMLElement>('[role="tree"]')) {
      if (initializedTrees.has(tree) && tree.querySelector('[role="treeitem"][tabindex="0"]')) continue;
      const first = tree.querySelector<HTMLElement>('[role="treeitem"]');
      if (first) {
        first.tabIndex = 0;
        initializedTrees.add(tree);
      }
    }
  }

  function onViewFocusIn(e: FocusEvent): void {
    const item = (e.target as Element | null)?.closest<HTMLElement>('[role="treeitem"]');
    const tree = item?.closest<HTMLElement>('[role="tree"]');
    if (item && tree) setTreeStop(tree, item);
  }

  function onViewKeyDown(e: KeyboardEvent): void {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    const t = e.target as HTMLElement | null;
    if (!t || t.getAttribute('role') !== 'treeitem') return;
    const tree = t.closest<HTMLElement>('[role="tree"]');
    if (!tree) return;
    const all = Array.from(tree.querySelectorAll<HTMLElement>('[role="treeitem"]'));
    const i = all.indexOf(t);
    if (i < 0) return;
    const level = (el: Element): number => Number(el.getAttribute('aria-level')) || 1;
    const rtl = getComputedStyle(t).direction === 'rtl';
    const inKey = rtl ? 'ArrowLeft' : 'ArrowRight';
    const outKey = rtl ? 'ArrowRight' : 'ArrowLeft';
    let j = -1;
    if (e.key === 'ArrowDown') j = Math.min(all.length - 1, i + 1);
    else if (e.key === 'ArrowUp') j = Math.max(0, i - 1);
    else if (e.key === 'Home') j = 0;
    else if (e.key === 'End') j = all.length - 1;
    else if (e.key === inKey && t.getAttribute('aria-expanded') === 'true') {
      // An open container: step to its first child.
      if (all[i + 1] && level(all[i + 1]) > level(t)) j = i + 1;
    } else if (e.key === outKey) {
      // A leaf or a closed container: step to the parent row.
      const lv = level(t);
      for (let k = i - 1; k >= 0; k--) if (level(all[k]) < lv) { j = k; break; }
    } else return;
    e.preventDefault();
    if (j < 0 || j === i) return;
    setTreeStop(tree, all[j]);
    all[j].focus();
  }

  $effect(() => {
    const root = viewEl;
    if (!root) return;
    root.addEventListener('focusin', onViewFocusIn);
    root.addEventListener('keydown', onViewKeyDown);
    return () => {
      root.removeEventListener('focusin', onViewFocusIn);
      root.removeEventListener('keydown', onViewKeyDown);
    };
  });

  // Keep one Tab stop per record tree whenever rows or expansion state change.
  $effect(() => {
    const root = viewEl;
    void objRows;
    void exp.version;
    void reveals.size;
    if (!root) return;
    untrack(() => ensureTreeStops(root));
  });

  function fieldMenu(e: MouseEvent | KeyboardEvent, ctx: FieldCtx): void {
    if (mini) return;
    const items: MenuItem[] = [];
    const editableHere = canEdit && (ctx.colIdx === -1 || flow.isEditableCell(ctx.colIdx));
    // SQL: a top-level row IS a column — it can be set, never removed/renamed.
    // …and Mongo's `_id` can be changed (a reviewed rename) but never removed.
    const sqlColumn = (engine !== 'mongodb' || ctx.path === '_id') && ctx.topLevel;
    const parent = ctx.path.includes('.') ? ctx.path.slice(0, ctx.path.lastIndexOf('.')) : '';
    if (editableHere) {
      if (!ctx.container) items.push({ label: 'Edit value', icon: 'edit', action: ctx.edit });
      items.push({
        label: 'Set null',
        icon: 'x',
        disabled: ctx.value === null,
        action: () => flow.parkPath(ctx.rowIdx, ctx.colIdx, ctx.path, { kind: 'null', raw: '' }),
      });
      if (!sqlColumn) {
        items.push({
          label: engine === 'mongodb' ? 'Delete field ($unset)…' : 'Delete field…',
          icon: 'trash',
          danger: true,
          action: () => void deleteField(ctx),
        });
        items.push({
          label: 'Rename field…',
          icon: 'edit',
          disabled: engine === 'mongodb' && ctx.inArray,
          action: () => void renameField(ctx),
        });
      }
      // Inside this container, or beside this field. A SQL row can't grow a
      // column, so only paths inside a JSON column offer it.
      const addParent = ctx.container ? ctx.path : parent;
      if (engine === 'mongodb' || addParent !== '') {
        items.push({
          label: ctx.container ? 'Add field inside…' : 'Add field here…',
          icon: 'plus',
          // A new TOP-LEVEL field belongs to no column (-1).
          action: () => void addField(ctx.rowIdx, addParent === '' ? -1 : ctx.colIdx, addParent),
        });
      }
      items.push({ separator: true });
    }
    items.push(
      { label: 'Copy path', icon: 'file', action: () => copyWithToast(ctx.path) },
      {
        label: 'Copy value',
        icon: 'file',
        action: () =>
          copyWithToast(ctx.value === null || ctx.value === undefined ? '' : isComplex(ctx.value) ? prettyJson(ctx.value) : cellStr(ctx.value)),
      },
    );
    if (sqlColumn && canEdit) {
      items.push({ separator: true }, { label: "Columns can’t be removed from a row", disabled: true });
    }
    ctxMenu.show(e, items);
  }

  function recordMenu(e: MouseEvent, obj: Record<string, unknown>, idx: number): void {
    const items: MenuItem[] = [];
    if (canEdit) {
      if (engine === 'mongodb') items.push({ label: 'Add field…', icon: 'plus', action: () => void addField(idx, -1, '') });
      items.push(
        { label: 'Insert document…', icon: 'plus', action: () => flow.openDocEditor(-1) },
        { label: 'Replace document (JSON)…', icon: 'edit', action: () => flow.openDocEditor(idx) },
        { separator: true },
      );
    }
    items.push(
      { label: flow.rawDocLabel, icon: 'eye', action: () => flow.openRawDoc(idx) },
      { label: 'Copy as JSON', icon: 'file', action: () => copyWithToast(prettyJson(obj), ['Copied', 'Record JSON copied']) },
      { label: 'Export…', icon: 'arrowDown', action: () => exportRecord(obj, idx) },
    );
    if (oncompare) {
      items.push({
        label: comparePick === null ? 'Compare with…' : comparePick === idx ? 'Cancel compare' : 'Compare with the picked record',
        icon: 'split',
        action: () => (comparePick === idx ? (comparePick = null) : pickCompare(idx)),
      });
    }
    ctxMenu.show(e, items);
  }
  const fieldCaps = new SvelteMap<number, number>();
  function fieldLimit(idx: number): number {
    return fieldCaps.get(idx) ?? VERTICAL_FIELD_STEP;
  }
  function showMoreFields(idx: number): void {
    fieldCaps.set(idx, fieldLimit(idx) + VERTICAL_FIELD_STEP);
  }
  $effect(() => {
    void result;
    fieldCaps.clear();
  });
</script>

<div class="alt-view" bind:this={viewEl}>
  {#if !mini}
    {#if !viewport.isPhone || objRows.some(r => Object.values(r.obj).some(isComplex))}
    <div class="vv-tools" data-find-skip>
      <button class="vv-tool" onclick={expandAll} title="Open every nested field of the drawn records">Expand all</button>
      <button class="vv-tool" onclick={() => setMode('none')} title="Close every nested field">Collapse all</button>
      <button class="vv-tool" onclick={() => setMode('budget')} title="Back to the default: open what fits the node budget" disabled={!resettable}>Reset</button>
      <button
        class="vv-tool"
        disabled={flow.filterStale || objRows.length === 0}
        onclick={() => copyWithToast(prettyJson(objRows.map((r) => r.obj)), ['Copied', `${objRows.length} records copied as JSON`])}
        title="Copy the {objRows.length} drawn records as a JSON array"
      >{objRows.length < totalRows ? `Copy shown JSON (${objRows.length})` : 'Copy all JSON'}</button>
      {#if oncopyall && objRows.length < totalRows}
        <button
          class="vv-tool"
          disabled={flow.filterStale}
          onclick={oncopyall}
          title="Copy all {totalRows.toLocaleString()} filtered records as a JSON array"
        >Copy all filtered ({totalRows.toLocaleString()})</button>
      {/if}
      {#if canEdit}<span class="vv-hint dim"><Icon name="edit" size={12} />double-click or Enter to edit · right-click, ⋯ or ⇧F10 for more</span>{/if}
    </div>
    {/if}
  {/if}
  {#if comparePick !== null}
    <div class="compare-banner" data-find-skip>
      <Icon name="split" size={12} />
      <span>Comparing record #{comparePick + 1} — pick a second record from its ⋯ menu.</span>
      <button type="button" class="vv-tool" onclick={() => (comparePick = null)}>Cancel</button>
    </div>
  {/if}
  {#if viewTruncated}<div class="alt-note dim" data-find-skip>Showing first {viewCap} of {totalRows} rows.</div>{/if}
  {#each objRows as { obj, idx }, ri (idx)}
    {@const plan = plans[ri] ?? new Set<string>()}
    {@const flim = fieldLimit(idx)}
    <div class="vrec" class:selected={flow.selected.has(idx)} class:compare-pick={comparePick === idx} data-jrec={ri}>
      <div class="vrec-head mono" data-find-skip>
        {#if !mini}
          <label class="record-choice">
            <input type="checkbox" checked={flow.selected.has(idx)} disabled={flow.filterStale} onclick={(e) => flow.toggleRow(idx, e)} aria-label="Select row {idx + 1}" />
            <span>#{idx + 1}</span>
          </label>
        {:else}
          <span>#{idx + 1}</span>
        {/if}
        {#if comparePick === idx}<span class="vrec-tag">comparing</span>{/if}
        <span class="grow"></span>
        {#if canEdit}
          <button class="jrec-copy" title="Edit this record (opens a review before running)" aria-label="Edit record" onclick={() => flow.openDocEditor(idx)}><Icon name="edit" size={12} /></button>
        {/if}
        {#if !mini}
          <button class="jrec-copy vrec-more" title="Record actions" aria-label="Record actions" onclick={(e) => recordMenu(e, obj, idx)}><Icon name="more" size={14} /></button>
        {/if}
      </div>
      <div class="vfields" role="tree" aria-label="Record {idx + 1} fields">
      {#each fields.slice(0, flim) as vci (vci)}
        {@const c = result.columns[vci]}
        {@const cv = columnValue(idx, vci, obj[uniqueColNames[vci]])}
        <VerticalTree
          value={cv.value}
          path={c.name}
          depth={0}
          label={uniqueColNames[vci]}
          expansion={exp}
          {plan}
          editable={canEdit}
          rowIdx={idx}
          colIdx={vci}
          {flow}
          {engine}
          cellDraft={cv.draft}
          onfieldmenu={mini ? undefined : fieldMenu}
          reveal={reveals.get(idx)}
        />
      {/each}
      {#if result.columns.length > flim}
        <div class="vfield-more" data-find-skip>
          <button type="button" class="vv-tool" onclick={() => showMoreFields(idx)}>
            Show +{Math.min(VERTICAL_FIELD_STEP, result.columns.length - flim)} fields ({flim} of {result.columns.length})
          </button>
        </div>
      {/if}
      {#each phantomFields(idx) as [k] (k)}
        <VerticalTree value={undefined} path={k} depth={0} label={k} expansion={exp} {plan} editable={canEdit} rowIdx={idx} colIdx={-1} {flow} {engine} onfieldmenu={mini ? undefined : fieldMenu} phantom />
      {/each}
      </div>
    </div>
  {/each}
  {#if altRemaining > 0}
    <button class="alt-more" onclick={onshowmore} data-find-skip>
      Show {Math.min(altBatchSize(result.columns.length), altRemaining)} more · {altRemaining} not rendered
    </button>
  {/if}
</div>

<style>
  .alt-view {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 4px 2px;
  }
  .alt-note {
    font-size: var(--fs-xs);
    padding: 4px 6px 8px;
  }
  /* Expand / Collapse / Reset strip above the records. */
  .vv-tools {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 2px 4px 8px;
    flex-wrap: wrap;
  }
  .vv-tool {
    height: 20px;
    padding: 0 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .vv-tool:hover:not(:disabled) {
    color: var(--text);
    border-color: var(--accent-line);
  }
  .vv-tool:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .vv-hint {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-inline-start: auto;
    font-size: var(--fs-xs);
  }
  /* Batch pager for the non-virtualized alt views. */
  .alt-more {
    display: block;
    width: 100%;
    padding: 6px 10px;
    margin: 2px 0 10px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .alt-more:hover {
    color: var(--text);
    border-color: var(--accent);
  }
  /* The record-header pencil / ⋯ (shared idiom with the JSON view's .jrec-head). */
  .jrec-copy {
    display: inline-flex;
    align-items: center;
    padding: 2px;
    color: var(--text-dim);
    background: none;
    border: none;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .jrec-copy:hover {
    color: var(--text);
    background: var(--hover);
  }
  .vrec-more {
    font-size: var(--fs-m);
    line-height: 1;
    padding: 0 4px;
  }
  .vrec {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    margin-bottom: 8px;
    overflow: hidden;
    content-visibility: auto;
    contain-intrinsic-size: auto 160px;
  }
  .compare-banner {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    margin-block-end: var(--sp-2);
    border-radius: var(--radius-s);
    border: 1px solid var(--accent-line);
    background: var(--accent-soft);
    color: var(--accent-text);
    font-size: var(--fs-xs);
  }
  .compare-banner .vv-tool {
    margin-inline-start: auto;
  }
  .vrec.selected { border-color: var(--accent-line-strong); content-visibility: visible; }
  .vrec.selected .vrec-head { color: var(--accent-text); background: var(--accent-soft); }
  .record-choice { display: inline-flex; gap: var(--sp-1); align-items: center; cursor: pointer; }
  @media (max-width: 640px) {
    .record-choice, .jrec-copy, .vv-tool { min-height: 44px; min-width: 44px; }
    .vv-hint { display: none; }
  }
  .vrec.compare-pick {
    border-color: var(--accent-line-strong);
  }
  .vrec-head {
    display: flex;
    align-items: center;
    gap: 6px;
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    padding: 3px 8px;
    border-bottom: 1px solid var(--border);
  }
  .vrec-tag {
    font-size: var(--fs-xs);
    color: var(--accent-text);
  }
</style>
