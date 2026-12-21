<script lang="ts">
  // Shared crisp Console + Structured JSON Log Formatter + stacktrace file:line
  // linkifier used across both `IdeDebuggerPanel` and `IdeRunPanel`. Rows are
  // keyed and cleared by sequence number (never by array index, which slides
  // once the buffer is capped), and evaluations sit where they were made.
  import type { Snippet } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import { copyWithToast } from '../../../lib/clipboard';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { scrollBehavior } from '../../../lib/motion';
  import {
    ide,
    ideBasename,
    type IdeReplEntry,
    type IdeSearchItem,
  } from '../ideStore.svelte';
  import { pushIdeNavLocation } from '../editor/ideEditorStoreBridge.svelte';
  import { ideDockPrefs } from './ideDockPrefs.svelte';
  import IdeVarRows from './IdeVarRows.svelte';
  import { interleaveRepl } from './ideConsoleModel';
  import { linkLogLineToStop, type DebuggerStopMarker, type LogStopLink } from './ideDebugRuntimeChecks';
  import {
    isPlainErrorLine,
    parsePlainTextSegments,
    parseStructuredJsonLog,
    stripAnsiCodes,
    type ConsoleFileLink,
    type ParsedJsonLog,
    type PlainSegment,
  } from './ideLogParser';

  export interface ConsoleLineInput {
    text: string;
    isError?: boolean;
    /** Monotonic sequence number (default: position + 1). */
    seq?: number;
    /** Last sequence number that wrote to this line (a stitched line). */
    endSeq?: number;
    /** Stable row key (default: `seq`). */
    key?: string;
  }

  interface Props {
    sessionKey?: string;
    lines: readonly ConsoleLineInput[];
    replEntries?: readonly IdeReplEntry[];
    emptyText?: string;
    title?: string;
    clearLabel?: string;
    cwd?: string | null;
    /** Recorded debugger stops so console lines can link directly to the matching stop (OT-17.13). */
    stopMarkers?: readonly DebuggerStopMarker[];
    configId?: string | null;
    onjumptostop?: (stopSeq: number, file: string | null, line: number | null) => void;
    onclear?: () => void;
    footer?: Snippet;
  }

  let {
    sessionKey = '',
    lines,
    replEntries = [],
    emptyText = 'Program output appears here.',
    title,
    clearLabel = 'Clear console output',
    cwd = null,
    stopMarkers = [],
    configId = null,
    onjumptostop,
    onclear,
    footer,
  }: Props = $props();

  function stopLinkForRow(row: PreparedRow): LogStopLink | null {
    if (stopMarkers.length === 0) return null;
    const link = linkLogLineToStop({ seq: row.seq, text: row.clean, configId }, stopMarkers);
    return link && link.matchBasis === 'file_line_and_sequence' ? link : null;
  }

  const LOG_CAP = 500;
  const PARSE_CACHE_MAX = 2_500;

  let filterQuery = $state('');
  let debouncedFilter = $state('');
  let showAll = $state(false);
  /** Lines up to this sequence number were cleared. */
  let clearedSeq = $state(0);
  let expandedJsonRows = $state<Record<string, boolean>>({});
  let replOpen = $state<Record<string, boolean>>({});
  let replPaths = $state<Record<string, boolean>>({});
  let scrollEl = $state<HTMLDivElement>();
  let stickBottom = $state(true);

  $effect(() => {
    const raw = filterQuery.trim().toLowerCase();
    if (!raw) {
      debouncedFilter = '';
      return;
    }
    const timer = setTimeout(() => {
      debouncedFilter = raw;
    }, 80);
    return () => clearTimeout(timer);
  });

  interface CachedLineParse {
    rawText: string;
    clean: string;
    cleanLower: string;
    plainError: boolean;
    jsonChecked: boolean;
    json: ParsedJsonLog | null;
    segments: PlainSegment[] | null;
  }

  const parseCache = new Map<number, CachedLineParse>();
  let scrollRaf = 0;
  let autoScrollRaf = 0;
  $effect(() => () => {
    if (scrollRaf) { cancelAnimationFrame(scrollRaf); scrollRaf = 0; }
    if (autoScrollRaf) { cancelAnimationFrame(autoScrollRaf); autoScrollRaf = 0; }
  });

  function getCachedLine(seq: number, rawText: string, wantJson: boolean): CachedLineParse {
    let entry = parseCache.get(seq);
    if (!entry || entry.rawText !== rawText) {
      const clean = stripAnsiCodes(rawText).replace(/\r?\n$/, '');
      entry = {
        rawText,
        clean,
        cleanLower: clean.toLowerCase(),
        plainError: isPlainErrorLine(clean),
        jsonChecked: wantJson,
        json: wantJson ? parseStructuredJsonLog(clean) : null,
        segments: null,
      };
      if (parseCache.size >= PARSE_CACHE_MAX) {
        const oldest = parseCache.keys().next().value;
        if (oldest !== undefined) parseCache.delete(oldest);
      }
      parseCache.set(seq, entry);
    } else if (wantJson && !entry.jsonChecked) {
      entry.jsonChecked = true;
      entry.json = parseStructuredJsonLog(entry.clean);
    }
    return entry;
  }

  function getCachedSegments(row: PreparedRow): PlainSegment[] {
    if (row.cached.segments === null) {
      row.cached.segments = parsePlainTextSegments(row.clean);
    }
    return row.cached.segments;
  }

  const seqOf = (l: ConsoleLineInput, i: number): number => l.seq ?? i + 1;
  const lastSeq = $derived(lines.length > 0 ? (lines[lines.length - 1].endSeq ?? seqOf(lines[lines.length - 1], lines.length - 1)) : 0);

  let lastSessionKey = '';
  $effect(() => {
    const k = sessionKey;
    if (k !== lastSessionKey) {
      lastSessionKey = k;
      parseCache.clear();
      clearedSeq = 0;
      expandedJsonRows = {};
      replOpen = {};
      replPaths = {};
      showAll = false;
      stickBottom = true;
    } else if (lastSeq < clearedSeq) {
      parseCache.clear();
      clearedSeq = 0; // the counter restarted (a restarted session)
    }
  });

  interface PreparedRow {
    key: string;
    seq: number;
    clean: string;
    isError: boolean;
    json: ParsedJsonLog | null;
    cached: CachedLineParse;
  }

  // Start index of the first non-cleared line (avoids allocating a full O(N) wrapper
  // array on every streamed log line).
  const activeStartIdx = $derived.by((): number => {
    if (clearedSeq === 0) return 0;
    const n = lines.length;
    for (let i = 0; i < n; i++) {
      const seq = seqOf(lines[i], i);
      if ((lines[i].endSeq ?? seq) > clearedSeq) return i;
    }
    return n;
  });

  const activeCount = $derived(Math.max(0, lines.length - activeStartIdx));

  function buildPreparedRow(src: ConsoleLineInput, seq: number, pretty: boolean): PreparedRow {
    const cached = getCachedLine(seq, src.text, pretty);
    const json = pretty ? cached.json : null;
    return {
      key: src.key ?? String(seq),
      seq,
      clean: cached.clean,
      isError: Boolean(src.isError) || (json ? json.tone === 'error' : cached.plainError),
      json,
      cached,
    };
  }

  // Fast path: when unfiltered and capped, only parse the visible tail (LOG_CAP lines)
  // instead of re-building PreparedRow objects for all hidden lines on every chunk.
  const viewRows = $derived.by((): { rows: PreparedRow[]; totalFiltered: number; hiddenCount: number } => {
    const q = debouncedFilter;
    const pretty = ideDockPrefs.consolePrettyJson;
    const start = activeStartIdx;
    const totalActive = lines.length - start;
    if (!q && !showAll && totalActive > LOG_CAP) {
      const tailStart = lines.length - LOG_CAP;
      const rows = new Array<PreparedRow>(LOG_CAP);
      for (let i = 0; i < LOG_CAP; i++) {
        const idx = tailStart + i;
        const src = lines[idx];
        rows[i] = buildPreparedRow(src, seqOf(src, idx), pretty);
      }
      return { rows, totalFiltered: totalActive, hiddenCount: totalActive - LOG_CAP };
    }
    const out: PreparedRow[] = [];
    for (let idx = start; idx < lines.length; idx++) {
      const src = lines[idx];
      const seq = seqOf(src, idx);
      const cached = getCachedLine(seq, src.text, pretty);
      if (q && !cached.cleanLower.includes(q)) continue;
      const json = pretty ? cached.json : null;
      out.push({
        key: src.key ?? String(seq),
        seq,
        clean: cached.clean,
        isError: Boolean(src.isError) || (json ? json.tone === 'error' : cached.plainError),
        json,
        cached,
      });
    }
    const hidden = !showAll && out.length > LOG_CAP ? out.length - LOG_CAP : 0;
    return {
      rows: hidden > 0 ? out.slice(-LOG_CAP) : out,
      totalFiltered: out.length,
      hiddenCount: hidden,
    };
  });

  const filteredRepl = $derived.by((): readonly IdeReplEntry[] => {
    const q = debouncedFilter;
    if (!q) return replEntries;
    return replEntries.filter(
      (r) => r.expression.toLowerCase().includes(q) || r.result.toLowerCase().includes(q),
    );
  });

  const hiddenCount = $derived(viewRows.hiddenCount);
  const filteredTotalCount = $derived(viewRows.totalFiltered);
  const visibleRows = $derived(viewRows.rows);
  const hasAnyContent = $derived(activeCount > 0 || replEntries.length > 0);
  // Evaluations hidden with the capped lines stay hidden with them.
  const visibleRepl = $derived(
    hiddenCount > 0 && visibleRows.length > 0
      ? filteredRepl.filter((r) => typeof r.afterSeq !== 'number' || r.afterSeq >= visibleRows[0].seq - 1)
      : filteredRepl,
  );
  const items = $derived(interleaveRepl(visibleRows, visibleRepl));

  $effect(() => {
    void activeCount;
    void lastSeq;
    void replEntries.length;
    const el = scrollEl;
    if (!el || !stickBottom) return;
    if (autoScrollRaf) return;
    autoScrollRaf = requestAnimationFrame(() => {
      autoScrollRaf = 0;
      if (scrollEl && stickBottom) scrollEl.scrollTop = scrollEl.scrollHeight;
    });
  });

  function onScroll(): void {
    if (scrollRaf) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = 0;
      const el = scrollEl;
      if (!el) return;
      stickBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 28;
    });
  }

  function jumpToBottom(): void {
    const el = scrollEl;
    if (!el) return;
    stickBottom = true;
    el.scrollTo({ top: el.scrollHeight, behavior: scrollBehavior() });
  }

  function toggleRowExpand(key: string): void {
    expandedJsonRows = { ...expandedJsonRows, [key]: !expandedJsonRows[key] };
  }

  async function toggleRepl(entry: IdeReplEntry): Promise<void> {
    const ref = entry.variables_reference ?? 0;
    const next = !replOpen[entry.id];
    replOpen = { ...replOpen, [entry.id]: next };
    if (next && ref > 0 && !ide.expandedVariables[ref]) await ide.expandVariables(ref);
  }

  function clearConsole(): void {
    clearedSeq = lastSeq;
    expandedJsonRows = {};
    replOpen = {};
    onclear?.();
  }

  function copyAll(): void {
    const q = debouncedFilter;
    const pretty = ideDockPrefs.consolePrettyJson;
    const allFiltered: PreparedRow[] = [];
    for (let idx = activeStartIdx; idx < lines.length; idx++) {
      const src = lines[idx];
      const seq = seqOf(src, idx);
      const cached = getCachedLine(seq, src.text, pretty);
      if (q && !cached.cleanLower.includes(q)) continue;
      const json = pretty ? cached.json : null;
      allFiltered.push({
        key: src.key ?? String(seq),
        seq,
        clean: cached.clean,
        isError: Boolean(src.isError) || (json ? json.tone === 'error' : cached.plainError),
        json,
        cached,
      });
    }
    const text = interleaveRepl(allFiltered, filteredRepl)
      .map((it) => (it.kind === 'line' ? it.line.clean.trimEnd() : `> ${it.entry.expression}\n${it.entry.result}`))
      .filter(Boolean)
      .join('\n');
    if (text) void copyWithToast(text, 'console output');
  }

  async function openConsoleLink(link: ConsoleFileLink): Promise<void> {
    const raw = link.file.trim();
    if (!raw) return;
    if (ide.activePath) pushIdeNavLocation(ide.activePath, ide.cursorInfo.line, ide.cursorInfo.col);
    if (raw.startsWith('/')) {
      await ide.openFile(raw, { line: link.line, col: link.col, preview: false });
      return;
    }
    const cleanRel = raw.replace(/^\.\//, '').replace(/^\/+/, '');
    const suffix = `/${cleanRel}`;
    const base = ideBasename(cleanRel);
    const normCwd = cwd ? cwd.replace(/\/+$/, '') : '';
    const cwdExact = normCwd ? `${normCwd}/${cleanRel}` : '';

    // 1. Prefer an exact match under the run/debug working directory before falling back.
    if (cwdExact) {
      const openCwd = ide.tabs.find((t) => t.path === cwdExact);
      if (openCwd) { await ide.openFile(openCwd.path, { line: link.line, col: link.col, preview: false }); return; }
      for (const entries of Object.values(ide.childrenByDir)) {
        const hit = entries.find((e) => e.kind === 'file' && e.path === cwdExact);
        if (hit) { await ide.openFile(hit.path, { line: link.line, col: link.col, preview: false }); return; }
      }
      if (ide.target.root) {
        try {
          const res = await api.post<{ items: IdeSearchItem[] }>('/ide/search', {
            target: ide.targetPayload, query: base, mode: 'files', scope_path: normCwd, limit: 25,
          });
          const items = res.items ?? [];
          const cwdHit = items.find((it) => it.path === cwdExact) ?? items.find((it) => it.path.startsWith(`${normCwd}/`) && it.path.endsWith(suffix));
          if (cwdHit) { await ide.openFile(cwdHit.path, { line: link.line, col: link.col, preview: false }); return; }
        } catch { /* fall through */ }
      }
    }

    // 2. Gather deduplicated candidate matches across open tabs, loaded folders, and workspace search.
    const candidates: string[] = [];
    const seen = new Set<string>();
    const addCandidate = (p: string): void => {
      const norm = ide.resolvePath(p);
      if (norm && !seen.has(norm)) { seen.add(norm); candidates.push(norm); }
    };
    for (const t of ide.tabs) if (t.path.endsWith(suffix)) addCandidate(t.path);
    for (const entries of Object.values(ide.childrenByDir)) {
      for (const e of entries) if (e.kind === 'file' && e.path.endsWith(suffix)) addCandidate(e.path);
    }
    if (ide.target.root) {
      try {
        const res = await api.post<{ items: IdeSearchItem[] }>('/ide/search', {
          target: ide.targetPayload, query: base, mode: 'files', limit: 25,
        });
        const items = res.items ?? [];
        for (const it of items) if (it.path.endsWith(suffix)) addCandidate(it.path);
        if (candidates.length === 0) for (const it of items) if (ideBasename(it.path) === base) addCandidate(it.path);
      } catch { /* fall back */ }
    }
    if (candidates.length === 1) {
      await ide.openFile(candidates[0], { line: link.line, col: link.col, preview: false });
      return;
    }
    if (candidates.length > 1) {
      const cwdScoped = normCwd ? candidates.filter((p) => p.startsWith(`${normCwd}/`)) : [];
      if (cwdScoped.length === 1) {
        await ide.openFile(cwdScoped[0], { line: link.line, col: link.col, preview: false });
        return;
      }
      const { value } = await confirmer.choose(`Multiple files match “${cleanRel}”. Pick which file to open:`, {
        title: 'Choose file',
        options: candidates.slice(0, 8).map((p) => ({ label: ide.relativePath(p) || p, value: p, kind: 'normal' })),
      });
      if (value) await ide.openFile(value, { line: link.line, col: link.col, preview: false });
      return;
    }
    await ide.openFile(cwdExact || ide.resolvePath(cleanRel), { line: link.line, col: link.col, preview: false });
  }
</script>

<div class="con-root" data-testid="ide-console-view">
  <header class="con-bar">
    {#if title}<span class="con-title">{title}</span>{/if}
    <button
      type="button"
      class="con-toggle"
      class:is-on={ideDockPrefs.consolePrettyJson}
      aria-pressed={ideDockPrefs.consolePrettyJson}
      title="Format structured JSON log lines"
      onclick={() => ideDockPrefs.setConsolePrettyJson(!ideDockPrefs.consolePrettyJson)}
      data-testid="ide-console-pretty-json"
    ><Icon name="format" size={12} /><span>Pretty JSON</span></button>
    <button
      type="button"
      class="con-toggle"
      class:is-on={ideDockPrefs.consoleWrapLines}
      aria-pressed={ideDockPrefs.consoleWrapLines}
      title="Soft-wrap long console lines"
      onclick={() => ideDockPrefs.setConsoleWrapLines(!ideDockPrefs.consoleWrapLines)}
      data-testid="ide-console-wrap"
    ><Icon name="wrap" size={12} /><span>Wrap</span></button>

    <div class="input-group con-filter">
      <Icon name="search" size={12} />
      <input type="search" dir="ltr" aria-label="Filter console output" placeholder="Filter logs…" bind:value={filterQuery} data-testid="ide-console-filter" />
    </div>

    <span class="grow"></span>
    {#if filterQuery.trim()}<span class="con-count dim">{filteredTotalCount}/{activeCount}</span>{/if}

    <button type="button" class="icon-btn" aria-label="Copy console output" title="Copy console output" disabled={!hasAnyContent} onclick={copyAll}>
      <Icon name="copy" size={12} />
    </button>
    <button type="button" class="icon-btn" aria-label={clearLabel} title={clearLabel} disabled={!hasAnyContent} onclick={clearConsole} data-testid="ide-console-clear">
      <Icon name="trash" size={12} />
    </button>
  </header>

  <div class="con-body-wrap">
    <div class="con-scroll" class:is-wrap={ideDockPrefs.consoleWrapLines} dir="ltr" bind:this={scrollEl} onscroll={onScroll}>
      {#if !hasAnyContent}
        <p class="con-empty dim">{emptyText}</p>
      {:else if filteredTotalCount === 0 && filteredRepl.length === 0}
        <div class="con-empty-filter">
          <span class="dim">No console lines match “{filterQuery.trim()}”.</span>
          <button type="button" class="btn small ghost" onclick={() => (filterQuery = '')}>Clear filter</button>
        </div>
      {:else}
        {#if hiddenCount > 0}
          <div class="con-cap-bar">
            <button type="button" class="btn small ghost" onclick={() => (showAll = true)}>
              Show all {filteredTotalCount} lines ({hiddenCount} earlier hidden)
            </button>
          </div>
        {/if}

        {#each items as item (item.kind === 'line' ? `l:${item.line.key}` : `r:${item.entry.id}`)}
          {#if item.kind === 'repl'}
            {@const entry = item.entry}
            {@const ref = entry.variables_reference ?? 0}
            {@const open = Boolean(replOpen[entry.id])}
            <div class="dbg-repl-item reveal-host" data-testid="ide-console-repl-entry">
              <div class="dbg-repl-expr mono">&gt; {entry.expression}</div>
              <div class="dbg-repl-res mono" class:is-err={entry.isError}>
                {#if ref > 0 && !entry.isError}
                  <button type="button" class="icon-btn con-repl-twisty" aria-expanded={open} aria-label={open ? `Collapse ${entry.expression}` : `Expand ${entry.expression}`} title={open ? `Collapse ${entry.expression}` : `Expand ${entry.expression}`} onclick={() => void toggleRepl(entry)}>
                    <Icon name={open ? 'chevronDown' : 'chevronRight'} size={12} />
                  </button>
                {/if}
                <span class="dbg-repl-val">{entry.result}</span>
                {#if entry.var_type}<span class="con-repl-type">{entry.var_type}</span>{/if}
                <button type="button" class="icon-btn reveal-on-hover" aria-label={`Copy result for ${entry.expression}`} title={`Copy result for ${entry.expression}`} onclick={() => void copyWithToast(entry.result, entry.expression)}>
                  <Icon name="copy" size={12} />
                </button>
              </div>
              {#if open && ref > 0}
                <div class="con-repl-children" role="list" aria-label={`Fields of ${entry.expression}`}>
                  <IdeVarRows
                    vars={ide.expandedVariables[ref] ?? []}
                    root={`repl:${entry.id}`}
                    chain={[{ name: entry.expression, value: entry.result, var_type: entry.var_type, variables_reference: ref }]}
                    openPaths={replPaths}
                    onsetopen={(p, o) => (replPaths = { ...replPaths, [p]: o })}
                  />
                </div>
              {/if}
            </div>
          {:else if item.line.json}
            {@const row = item.line}
            {@const j = item.line.json}
            {@const isOpen = Boolean(expandedJsonRows[row.key])}
            <div class="con-json-row" class:is-open={isOpen} data-testid="ide-console-json-line">
              <div class="con-json-main">
                {#if j.timestamp}<span class="con-ts mono">{j.timestamp}</span>{/if}
                <span class={`con-lvl mono is-${j.tone}`}>{j.levelLabel}</span>
                {#if j.caller}
                  {@const callerLink = j.caller}
                  <button
                    type="button"
                    class="con-file-link mono"
                    title={`Open ${callerLink.display} in editor`}
                    onclick={() => void openConsoleLink(callerLink)}
                    data-testid="ide-console-caller-link"
                  >{callerLink.display}</button>
                {/if}
                <span class="con-msg mono" class:is-err={j.tone === 'error'}>{j.message}</span>
                {#if j.extraEntries.length > 0}
                  <button
                    type="button"
                    class="con-fields-btn mono"
                    aria-expanded={isOpen}
                    aria-label={isOpen ? 'Collapse JSON log fields' : `Expand ${j.extraEntries.length} JSON log fields`}
                    title={isOpen ? 'Collapse JSON log fields' : 'Inspect raw JSON fields'}
                    onclick={() => toggleRowExpand(row.key)}
                  >
                    <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />
                    <span>{j.extraEntries.length === 1 ? '1 field' : `${j.extraEntries.length} fields`}</span>
                  </button>
                {/if}
              </div>
              {#if isOpen}
                <div class="con-json-detail">
                  <div class="con-kv-list">
                    {#each j.extraEntries as [k, v] (k)}
                      <div class="con-kv-row mono"><span class="con-kv-key">{k}:</span><span class="con-kv-val">{v}</span></div>
                    {/each}
                  </div>
                  <div class="con-json-actions">
                    <button type="button" class="btn small ghost" onclick={() => void copyWithToast(j.rawPretty, 'JSON log entry')}>
                      <Icon name="copy" size={12} /><span>Copy JSON</span>
                    </button>
                  </div>
                </div>
              {/if}
            </div>
          {:else}
            {@const row = item.line}
            {@const segs = getCachedSegments(row)}
            <div class="con-plain-line mono" class:is-err={row.isError} data-testid="ide-console-line">
              {#if row.clean.length === 0}
                {'\u00a0'}
              {:else}
                {#each segs as seg, sIdx (sIdx)}
                  {#if seg.kind === 'link'}
                    <button type="button" class="con-file-link mono" title={`Open ${seg.link.display} in editor`} onclick={() => void openConsoleLink(seg.link)}>{seg.link.display}</button>
                  {:else}
                    {seg.text}
                  {/if}
                {/each}
                {#if stopMarkers.length > 0 && onjumptostop}
                  {@const sLink = stopLinkForRow(row)}
                  {#if sLink}
                    <button
                      type="button"
                      class="con-stop-pill mono"
                      title={`Jump to debugger stop #${sLink.stopSeq}${sLink.file ? ` (${sLink.file}:${sLink.line ?? 1})` : ''}`}
                      onclick={() => onjumptostop(sLink.stopSeq, sLink.file, sLink.line)}
                      data-testid="ide-console-stop-link"
                    >stop #{sLink.stopSeq}</button>
                  {/if}
                {/if}
              {/if}
            </div>
          {/if}
        {/each}
      {/if}
    </div>

    {#if !stickBottom && hasAnyContent}
      <div class="con-tail-cta">
        <button type="button" class="btn small" onclick={jumpToBottom}><Icon name="arrowDown" size={12} /><span>Follow output</span></button>
      </div>
    {/if}
  </div>

  {#if footer}{@render footer()}{/if}
</div>

<style>
  .con-root { display: flex; flex-direction: column; flex: 1; block-size: 100%; min-block-size: 0; min-inline-size: 0; background: var(--term-bg); }
  .con-bar {
    display: flex; align-items: center; gap: 6px; block-size: 28px; min-block-size: 28px; max-block-size: 28px;
    padding-inline: 8px; border-block-end: 1px solid var(--border); background: var(--surface-2);
    flex-shrink: 0; overflow-x: auto; overflow-y: hidden;
  }
  .con-title { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); text-transform: uppercase; letter-spacing: 0.06em; margin-inline-end: 2px; white-space: nowrap; }
  .con-toggle {
    display: inline-flex; align-items: center; gap: 4px; block-size: 22px; padding-inline: 6px;
    border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface);
    color: var(--text-dim); font-size: var(--fs-xs); white-space: nowrap; cursor: pointer; flex-shrink: 0;
  }
  .con-toggle:hover { background: var(--hover); color: var(--text); }
  .con-toggle.is-on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .con-filter { block-size: 22px; inline-size: 164px; min-inline-size: 96px; font-size: var(--fs-xs); }
  .con-count { font-size: var(--fs-xs); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .con-body-wrap { position: relative; flex: 1; min-block-size: 0; min-inline-size: 0; display: flex; flex-direction: column; }
  .con-scroll { flex: 1; min-block-size: 0; min-inline-size: 0; overflow: auto; padding: 6px 10px; background: var(--term-bg); color: var(--text); font-size: var(--fs-xs); }
  .con-empty { margin: 0; padding-block: 8px; font-size: var(--fs-xs); }
  .con-empty-filter { display: flex; align-items: center; gap: 8px; padding-block: 8px; font-size: var(--fs-xs); }
  .con-cap-bar { padding-block-end: 6px; }
  .con-json-row { padding-block: 2px; border-block-end: 1px solid var(--separator); }
  .con-json-main { display: flex; align-items: baseline; gap: 6px; line-height: 1.45; white-space: nowrap; }
  .con-scroll.is-wrap .con-json-main { flex-wrap: wrap; white-space: normal; }
  .con-ts { color: var(--text-dim); font-size: var(--fs-xs); font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .con-lvl { display: inline-flex; align-items: center; justify-content: center; min-inline-size: 40px; padding-inline: 4px; border-radius: var(--radius-s); font-size: var(--fs-xs); font-weight: 600; flex-shrink: 0; }
  .con-lvl.is-info { background: var(--info-soft); color: var(--info); }
  .con-lvl.is-warn { background: var(--warning-soft); color: var(--warning); }
  .con-lvl.is-error { background: var(--danger-soft); color: var(--danger); }
  .con-lvl.is-debug { background: var(--surface-2); color: var(--text-dim); }
  .con-file-link { display: inline; padding: 0; border: 0; background: transparent; color: var(--accent-text); font-size: var(--fs-xs); text-decoration: underline; text-underline-offset: 2px; cursor: pointer; flex-shrink: 0; }
  .con-file-link:hover { color: var(--info); }
  .con-stop-pill {
    display: inline-flex; align-items: center; margin-inline-start: 6px; padding-inline: 6px; block-size: 16px;
    border: 1px solid var(--accent-line); border-radius: var(--radius-s);
    background: var(--accent-soft); color: var(--accent-text); font-size: var(--fs-xs); cursor: pointer;
  }
  .con-stop-pill:hover { background: var(--hover); }
  .con-msg { color: var(--text); font-size: var(--fs-xs); min-inline-size: 0; }
  .con-scroll.is-wrap .con-msg { white-space: pre-wrap; overflow-wrap: break-word; }
  .con-msg.is-err, .con-plain-line.is-err, .dbg-repl-res.is-err { color: var(--danger); }
  .con-fields-btn { display: inline-flex; align-items: center; gap: 2px; padding: 0 6px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; flex-shrink: 0; }
  .con-fields-btn:hover { background: var(--hover); color: var(--text); }
  .con-json-detail { margin-block: 4px; margin-inline-start: 16px; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); }
  .con-kv-list { display: flex; flex-direction: column; gap: 4px; }
  .con-kv-row { display: flex; align-items: baseline; gap: 6px; font-size: var(--fs-xs); line-height: 1.4; }
  .con-kv-key { color: var(--accent-text); font-weight: 500; flex-shrink: 0; }
  .con-kv-val { color: var(--text); white-space: pre-wrap; overflow-wrap: anywhere; }
  .con-json-actions { display: flex; justify-content: flex-end; margin-block-start: 6px; }
  .con-plain-line { font-size: var(--fs-xs); line-height: 1.45; white-space: pre; }
  .con-scroll.is-wrap .con-plain-line { white-space: pre-wrap; overflow-wrap: break-word; }
  .dbg-repl-item { padding-block: 4px; border-block-end: 1px solid var(--separator); }
  .dbg-repl-expr { color: var(--text-dim); font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .dbg-repl-res { display: flex; align-items: center; gap: 6px; color: var(--text); font-size: var(--fs-xs); overflow-wrap: anywhere; }
  .dbg-repl-val { flex: 1; min-inline-size: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .con-repl-twisty { inline-size: 18px; block-size: 18px; flex-shrink: 0; }
  .con-repl-children { margin-inline-start: -10px; }
  .con-repl-type { color: var(--text-dim); font-size: var(--fs-xs); max-inline-size: 140px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .con-tail-cta { position: absolute; inset-block-end: 8px; inset-inline-end: 12px; z-index: var(--z-sticky); }
</style>
