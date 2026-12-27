<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { getNumberFormat } from '../../lib/intlCache';
  import { plural } from '../../lib/plural';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const pageActive = usePageActive();
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { sectionLabel } from './sections';
  import SettingToggle from './SettingToggle.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { onMount, tick } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { DaemonLogs } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { escapeHtml } from '../../lib/html';
  import { settingsUi } from './settingsUiState.svelte';
  import { router } from '../../lib/router.svelte';
  import { COPY_FAILED_BODY, copyText, copyWithToast } from '../../lib/clipboard';

  type LogMode = 'all' | 'tail';

  const ALL_FILES = '__all__';
  /** Ring cap on what the page holds and renders. "All log files" was ~80k
   *  lines re-split, re-escaped and re-rendered through `{@html}` on every
   *  Live tick; the newest 5k lines are what anyone reads here (Copy copies
   *  what is shown — the files themselves are in the log folder). */
  const MAX_LINES = 5000;
  const MAX_LINE_CHARS = 8192;
  const MAX_TOTAL_BYTES = 1024 * 1024;
  const RENDER_WINDOW = 300;
  const RENDER_STEP = 200;

  let loading = $state(true);
  let refreshing = $state(false);
  let autoRefresh = $state(true);
  let follow = $state(true);
  let mode: LogMode = $state('all');
  let tailLines = $state(2000);
  let selected = $state('');
  let winStart = $state(0);
  // The input binds to `filterInput`; the (whole-buffer) filter pass runs on
  // `filter`, debounced so typing doesn't re-scan per keystroke.
  let filterInput = $state('');
  let filter = $state('');
  interface LogLine {
    id: number;
    raw: string;
    lower: string;
    html: string;
  }
  let nextLineId = 1;

  let lines = $state.raw<LogLine[]>([]);
  let endsWithNewline = false;
  let nextOffset = $state(0);
  let liveFile = '';
  let readGen = 0;
  let activeReadAbort: AbortController | null = null;
  // True when older lines were dropped — by the ring cap, byte cap, or daemon cap.
  let clipped = $state(false);
  let payload = $state.raw<DaemonLogs | null>(null);
  const logDir = $derived.by(() => payload?.log_dir || '~/Library/Logs/Otto');
  let logEl: HTMLDivElement | null = $state(null);
  let loadError = $state('');
  let wrap = $state(true);

  const esc = escapeHtml;
  const LEVEL_RE = /(^|\s)(ERROR|WARN|WARNING)(?=\s)/g;
  const COUNT_FMT = getNumberFormat();
  /** `raw` (search, Copy) keeps the whole line; only the rendered html is
   *  clipped at MAX_LINE_CHARS. The byte budget bounds the total. */
  function makeLogLine(raw: string, id = nextLineId++): LogLine {
    const shown = raw.length > MAX_LINE_CHARS ? `${raw.slice(0, MAX_LINE_CHARS)} … [line truncated]` : raw;
    const html = esc(shown).replace(
      LEVEL_RE,
      (_m, pre: string, lvl: string) => `${pre}<span class="lvl ${lvl === 'ERROR' ? 'err' : 'warn'}">${lvl}</span>`,
    );
    return { id, raw, lower: raw.toLowerCase(), html };
  }

  function enforceByteBudget(entries: LogLine[]): { kept: LogLine[]; cut: boolean } {
    let bytes = 0;
    let firstKeep = entries.length;
    for (let i = entries.length - 1; i >= 0; i--) {
      const len = entries[i].raw.length + 1;
      if (bytes + len > MAX_TOTAL_BYTES && firstKeep < entries.length) break;
      bytes += len;
      firstKeep = i;
    }
    return firstKeep > 0 ? { kept: entries.slice(firstKeep), cut: true } : { kept: entries, cut: false };
  }

  function countNonEmpty(list: LogLine[]): number {
    let n = 0;
    for (let i = 0; i < list.length; i++) {
      if (list[i].raw.length > 0) n++;
    }
    return n;
  }

  const visibleLines = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return lines;
    const out: LogLine[] = [];
    for (let i = 0; i < lines.length; i++) {
      if (lines[i].lower.includes(q)) out.push(lines[i]);
    }
    return out;
  });

  const lineCount = $derived(countNonEmpty(lines));
  const shownCount = $derived(filter.trim() ? countNonEmpty(visibleLines) : lineCount);
  const hasVisibleContent = $derived(shownCount > 0);
  const hasAnyContent = $derived(lines.some((l) => l.raw.trim().length > 0));
  const renderedLines = $derived.by(() => {
    const total = visibleLines.length;
    if (total <= RENDER_WINDOW) return visibleLines;
    if (follow) return visibleLines.slice(Math.max(0, total - RENDER_WINDOW));
    const start = Math.min(Math.max(0, winStart), Math.max(0, total - RENDER_WINDOW));
    return visibleLines.slice(start, Math.min(total, start + RENDER_WINDOW));
  });
  const hiddenAbove = $derived.by(() => {
    const total = visibleLines.length;
    if (total <= RENDER_WINDOW) return 0;
    return follow ? total - RENDER_WINDOW : Math.min(Math.max(0, winStart), Math.max(0, total - RENDER_WINDOW));
  });
  const hiddenBelow = $derived(Math.max(0, visibleLines.length - hiddenAbove - renderedLines.length));

  const status = $derived.by(() => {
    if (!payload) return '';
    const fileCount = payload.files.length;
    const linesText = filter.trim()
      ? `${COUNT_FMT.format(shownCount)} of ${COUNT_FMT.format(lineCount)} lines match`
      : `${COUNT_FMT.format(lineCount)} lines`;
    const clip = clipped ? ` (newest ${COUNT_FMT.format(mode === 'tail' ? Math.min(tailLines, MAX_LINES) : MAX_LINES)} kept)` : '';
    return `${linesText}${clip} · ${plural(fileCount, 'file')} in the log folder`;
  });

  $effect(() => {
    const q = filterInput;
    const id = setTimeout(() => (filter = q), 150);
    return () => clearTimeout(id);
  });

  /** Keep at most `max` lines (from the end); cheap — scans back from the end. */
  function capLines(s: string, max: number): { text: string; cut: boolean } {
    let idx = s.length;
    // A trailing newline terminates the last line; it doesn't start a new one.
    if (s.endsWith('\n')) idx -= 1;
    for (let n = 0; n < max; n++) {
      idx = s.lastIndexOf('\n', idx - 1);
      if (idx < 0) return { text: s, cut: false };
    }
    return { text: s.slice(idx + 1), cut: true };
  }

  function lineCap(): number {
    return mode === 'tail' && selected !== ALL_FILES ? Math.min(Math.max(1, tailLines), MAX_LINES) : MAX_LINES;
  }

  function splitIntoLogLines(s: string): { entries: LogLine[]; trailingNewline: boolean } {
    if (!s) return { entries: [], trailingNewline: false };
    const trailingNewline = s.endsWith('\n');
    const trimmed = trailingNewline ? s.slice(0, -1) : s;
    if (!trimmed) return { entries: [], trailingNewline };
    return { entries: trimmed.split('\n').map((p) => makeLogLine(p)), trailingNewline };
  }

  function setContent(next: string, serverTruncated: boolean): void {
    const { text, cut } = capLines(next, lineCap());
    const parsed = splitIntoLogLines(text);
    const budgeted = enforceByteBudget(parsed.entries);
    lines = budgeted.kept;
    endsWithNewline = parsed.trailingNewline;
    winStart = Math.max(0, lines.length - RENDER_WINDOW);
    const c = cut || serverTruncated || budgeted.cut;
    if (c !== clipped) clipped = c;
  }

  /** Incremental append for Live ticks: escapes/highlights ONLY the newly arrived lines. */
  function appendContent(chunk: string): void {
    if (!chunk) return;
    const cap = lineCap();
    const nextLines = lines.slice();
    const chunkEndsNewline = chunk.endsWith('\n');
    const body = chunkEndsNewline ? chunk.slice(0, -1) : chunk;
    const parts = body.length > 0 ? body.split('\n') : [];
    let startIdx = 0;
    let cut = clipped;
    if (!endsWithNewline && nextLines.length > 0 && parts.length > 0) {
      const tail = nextLines[nextLines.length - 1];
      nextLines[nextLines.length - 1] = makeLogLine(tail.raw + parts[0], tail.id);
      startIdx = 1;
    }
    for (let i = startIdx; i < parts.length; i++) nextLines.push(makeLogLine(parts[i]));
    if (nextLines.length > cap) {
      nextLines.splice(0, nextLines.length - cap);
      cut = true;
    }
    const budgeted = enforceByteBudget(nextLines);
    lines = budgeted.kept;
    endsWithNewline = chunkEndsNewline || (parts.length === 0 && endsWithNewline);
    if (cut || budgeted.cut !== clipped) clipped = cut || budgeted.cut;
  }

  function sameFiles(a: DaemonLogs | null, b: DaemonLogs): boolean {
    if (!a || a.log_dir !== b.log_dir || a.files.length !== b.files.length) return false;
    return a.files.every((f, i) => f.name === b.files[i].name);
  }

  function liveFileOf(data: DaemonLogs): string {
    return data.selected === ALL_FILES ? (data.files.at(-1)?.name ?? '') : data.selected;
  }

  // M23: keyed rows over the bounded `visibleLines` ring avoid rebuilding and
  // replacing a giant joined innerHTML string on every Live append.

  // Follow tails the log until the user scrolls up; "Jump to latest" resumes.
  function onLogScroll(): void {
    if (!logEl) return;
    const atBottom = logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < 24;
    if (follow && !atBottom) {
      winStart = Math.max(0, visibleLines.length - RENDER_WINDOW);
      follow = false;
    } else if (!follow && atBottom && hiddenBelow === 0) {
      follow = true;
    }
  }
  function jumpToLatest(): void {
    follow = true;
    winStart = Math.max(0, visibleLines.length - RENDER_WINDOW);
    if (logEl) logEl.scrollTop = logEl.scrollHeight;
  }
  async function copyLog(): Promise<void> {
    const text = visibleLines.map((l) => l.raw).join('\n');
    const ok = await copyText(text);
    if (ok) toasts.success(filter.trim() ? 'Matching lines copied' : 'Log copied');
    else toasts.error('Couldn’t copy the log', COPY_FAILED_BODY);
  }

  function startReadController(): AbortController {
    activeReadAbort?.abort();
    const ctrl = new AbortController();
    activeReadAbort = ctrl;
    return ctrl;
  }

  // Run once. A reactive initial read would subscribe to the selected
  // file and mode, cancel the explicit refresh and leave Live paused.
  onMount(() => {
    void loadInitial();
    return () => {
      readGen++;
      activeReadAbort?.abort();
      activeReadAbort = null;
    };
  });

  // Shared poll chain: a slow read never overlaps the next, and nothing runs
  // while the window is hidden (one catch-up read on return).
  $effect(() => {
    if (!autoRefresh) return;
    const p = pagePollWhileVisible((signal) => refreshIncremental(signal), { ms: 1500, immediate: false }, pageActive);
    return () => p.stop();
  });

  async function loadInitial(): Promise<void> {
    const gen = ++readGen;
    const ctrl = startReadController();
    loading = true;
    loadError = '';
    try {
      const data = await fetchLogs(mode, undefined, undefined, ctrl.signal);
      if (gen !== readGen || ctrl.signal.aborted) return;
      payload = data;
      selected = data.selected;
      liveFile = liveFileOf(data);
      setContent(data.content, data.truncated);
      nextOffset = data.next_offset;
      await maybeFollow();
    } catch (e) {
      if (gen !== readGen || ctrl.signal.aborted) return;
      // Inline with Retry (a toast left an empty toolbar with nothing under it).
      loadError = loadErrorText(e);
      autoRefresh = false;
    } finally {
      if (gen === readGen) loading = false;
    }
  }

  async function refreshFull(): Promise<void> {
    const gen = ++readGen;
    const ctrl = startReadController();
    refreshing = true;
    try {
      const data = await fetchLogs(mode, undefined, undefined, ctrl.signal);
      if (gen !== readGen || ctrl.signal.aborted) return;
      if (!sameFiles(payload, data) || payload?.selected !== data.selected || payload?.mode !== data.mode) payload = data;
      selected = data.selected;
      liveFile = liveFileOf(data);
      setContent(data.content, data.truncated);
      nextOffset = data.next_offset;
      await maybeFollow();
    } catch (e) {
      if (gen !== readGen || ctrl.signal.aborted) return;
      failed('Couldn’t refresh the log', e);
    } finally {
      if (gen === readGen) refreshing = false;
    }
  }

  /** Live tick: fetch only the bytes written since the last read of the live
   *  file (every mode — "All log files" and Tail included) and append. Falls
   *  back to a full read on rollover (a new newest file) or truncation. */
  async function refreshIncremental(signal?: AbortSignal): Promise<void> {
    if (refreshing || loading || loadError) return;
    if (!liveFile) {
      await refreshFull();
      return;
    }
    refreshing = true;
    let full = false;
    const gen = readGen;
    const file = liveFile;
    const from = nextOffset;
    try {
      const data = await fetchLogs('since', from, file, signal);
      // A full read (file/mode switch) landed meanwhile — drop this append.
      if (gen !== readGen || file !== liveFile || from !== nextOffset || signal?.aborted) return;
      if (
        (selected === ALL_FILES && data.files.at(-1)?.name !== liveFile) ||
        data.next_offset < nextOffset
      ) {
        full = true; // new day's file, or the file shrank under us
      } else {
        if (!sameFiles(payload, data)) payload = { ...data, selected, mode };
        if (data.truncated) setContent(data.content, true);
        else if (data.content) appendContent(data.content);
        nextOffset = data.next_offset;
        if (data.content) await maybeFollow();
      }
    } catch (e) {
      if (gen !== readGen || file !== liveFile || from !== nextOffset || signal?.aborted) return;
      failed('Couldn’t update the log', e);
    } finally {
      if (gen === readGen) refreshing = false;
    }
    if (full && gen === readGen) await refreshFull();
  }

  /** A failed read. While Live is on this ran every 1.5 s and stacked a toast
   *  per tick; pause Live instead and say so once. */
  function failed(title: string, e: unknown): void {
    const msg = loadErrorText(e);
    if (autoRefresh) {
      autoRefresh = false;
      toasts.error(`${title} — live updates paused`, `${msg} Turn Live back on to retry.`);
    } else {
      toasts.error(title, msg);
    }
  }

  async function fetchLogs(fetchMode: LogMode | 'since', offset?: number, file?: string, signal?: AbortSignal): Promise<DaemonLogs> {
    const params = new URLSearchParams();
    const f = file ?? selected;
    if (f) params.set('file', f);
    params.set('mode', fetchMode);
    if (fetchMode === 'tail') params.set('lines', String(Math.min(MAX_LINES, Math.max(1, tailLines))));
    if (fetchMode === 'since') params.set('offset', String(offset ?? 0));
    return api.get<DaemonLogs>(`/logs/daemon?${params.toString()}`, signal);
  }

  async function onFileChange(file: string): Promise<void> {
    selected = file;
    if (selected === ALL_FILES) mode = 'all';
    await refreshFull();
  }

  async function onModeChange(value: string): Promise<void> {
    mode = value === 'tail' ? 'tail' : 'all';
    await refreshFull();
  }

  async function maybeFollow(): Promise<void> {
    if (!follow) return;
    await tick();
    if (logEl) logEl.scrollTop = logEl.scrollHeight;
  }
</script>

<div class="settings-section logs-section">
  <PageHeader title={sectionLabel('logs')} subtitle={`${location.hostname || 'Otto daemon'} · ${payload?.log_dir ? '' : 'Default folder · '}${logDir}`}>
    {#snippet leading()}
      {#if settingsUi.daemonLogOrigin}
        <button class="btn small ghost" onclick={() => router.backTo('settings/daemon')}><Icon name="chevronLeft" size={12} /> Daemon</button>
      {/if}
    {/snippet}
    {#snippet actions()}
      <button class="btn small" data-icon="copy" data-overflow="-2" title={logDir} onclick={() => void copyWithToast(logDir, 'the log folder path')}>Copy folder path</button>
      <button class="btn small" data-icon="copy" data-overflow="-1" disabled={loading || !hasVisibleContent} onclick={() => void copyLog()}>
        <Icon name="copy" size={12} /> Copy logs
      </button>
      {#if !loadError}
        <button class="btn small" data-icon="refresh" disabled={refreshing || loading} onclick={() => void refreshFull()}>
          <Icon name="refresh" size={12} />
          {refreshing ? 'Refreshing…' : 'Refresh'}
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody padded={false} fill>

  {#if loading}
    <div class="pad"><Skeleton rows={8} height={34} /></div>
  {:else if loadError && !payload}
    <div class="pad">
      <LoadState what="the daemon logs" error={loadError} empty onretry={() => void loadInitial()} />
    </div>
  {:else}
    <div class="toolbar">
      <label class="field compact">
        <span>File</span>
        <select class="input mono" value={selected} onchange={(e) => onFileChange(e.currentTarget.value)}>
          <option value={ALL_FILES}>All log files</option>
          {#each payload?.files ?? [] as file (file.name)}
            <option value={file.name}>{file.name}</option>
          {/each}
        </select>
      </label>

      <label class="field mode">
        <span>Read</span>
        <!-- "All log files" always reads every file (newest content first,
             byte-capped by the daemon), so Tail is only offered for a single file. -->
        <select
          class="input"
          value={mode}
          onchange={(e) => onModeChange(e.currentTarget.value)}
          disabled={selected === ALL_FILES}
          title={selected === ALL_FILES ? 'Pick one file to tail it' : undefined}
        >
          <option value="all">Full file</option>
          <option value="tail">Tail</option>
        </select>
      </label>

      {#if mode === 'tail'}
        <label class="field lines">
          <span>Lines</span>
          <input
            class="input mono"
            type="number"
            min="1"
            max={MAX_LINES}
            bind:value={tailLines}
            title="Up to 5,000 lines — press Enter or Refresh to apply"
            onkeydown={(e) => e.key === 'Enter' && !isImeComposing(e) && refreshFull()}
          />
        </label>
      {/if}

      <label class="field search-field">
        <span>Filter</span>
        <input dir="ltr" class="input" type="search" placeholder="slack, telegram, bridge…" bind:value={filterInput} />
      </label>

      <div class="log-toggles">
        <SettingToggle
          label="Live"
          title="Poll for new log lines every 1.5 s"
          checked={autoRefresh}
          onchange={(on) => { autoRefresh = on; }}
        />
        <SettingToggle
          label="Follow"
          title="Keep the view scrolled to the newest line"
          checked={follow}
          onchange={(on) => {
            follow = on;
            if (on) jumpToLatest();
          }}
        />
        <SettingToggle
          label="Wrap"
          title="Wrap long lines"
          checked={wrap}
          onchange={(on) => { wrap = on; }}
        />
      </div>
    </div>

    <div class="log-meta">
      <span>{status}</span>
      {#if autoRefresh}<span class="live"><span class="live-dot" aria-hidden="true"></span>Live</span>{:else}<span>Paused</span>{/if}
    </div>

    <div class="log-wrap">
      {#if filter.trim() && !hasVisibleContent}
        <div class="no-match">
          No lines match “{filter.trim()}”.
          <button class="btn small ghost" onclick={() => (filterInput = filter = '')}>Clear filter</button>
        </div>
      {:else if !hasAnyContent}
        <!-- A fresh daemon (or a just-rotated file) has nothing yet — say so
             rather than show a blank terminal-coloured pane. -->
        <div class="no-match">
          {selected === ALL_FILES ? 'The log folder is empty.' : 'This log file is empty so far.'}
          {autoRefresh ? 'New lines appear here as the daemon writes them.' : 'Turn on Live to watch for new lines.'}
        </div>
      {/if}
      <div class="log-view" class:nowrap={!wrap} bind:this={logEl} onscroll={onLogScroll} role="textbox" aria-readonly="true" aria-multiline="true" tabindex="0" aria-label="Daemon log">
        {#if hiddenAbove > 0}
          <button class="btn small ghost win-btn" onclick={() => { follow = false; winStart = Math.max(0, hiddenAbove - RENDER_STEP); }}>Show earlier lines ({hiddenAbove} above)</button>
        {/if}
        {#each renderedLines as line (line.id)}
          <!-- eslint-disable-next-line svelte/no-at-html-tags -- escaped in `makeLogLine` -->
          <div class="log-line">{@html line.html || '\u200b'}</div>
        {/each}
        {#if hiddenBelow > 0}
          <button class="btn small ghost win-btn" onclick={() => { winStart = Math.min(Math.max(0, visibleLines.length - RENDER_WINDOW), hiddenAbove + RENDER_STEP); }}>Show newer lines ({hiddenBelow} below)</button>
        {/if}
      </div>
      {#if !follow && hasVisibleContent}
        <button class="btn small jump" onclick={jumpToLatest}><Icon name="arrowDown" size={12} /> Jump to latest</button>
      {/if}
    </div>
  {/if}
  </PageBody>
</div>

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .pad {
    padding: 18px 20px;
  }
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 8px 12px;
    padding: 12px 20px;
    border-bottom: 1px solid var(--border);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
  }
  .field span {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .field.compact {
    width: 210px;
  }
  /* "Full file" / "Tail" — narrow, so Live · Follow · Wrap stay on the
     toolbar's one row at a 1280px window instead of wrapping to a second. */
  .field.mode {
    width: 120px;
  }
  .field.lines {
    width: 96px;
  }
  .search-field {
    flex: 1;
    min-width: 180px;
  }
  .log-toggles {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2) var(--sp-5);
  }
  .log-toggles > :global(.st) {
    padding-block: var(--sp-2);
  }
  .log-meta {
    min-height: 28px;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 12px;
    padding: 0 20px;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    border-bottom: 1px solid var(--border);
  }
  .live {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .live-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--status-working);
  }
  .log-wrap {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .no-match {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 12px 20px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .log-view {
    flex: 1;
    min-height: 0;
    margin: 0;
    padding: 14px 18px 32px;
    overflow: auto;
    background: var(--term-bg);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    border: 0;
  }
  .log-view.nowrap {
    white-space: pre;
    overflow-wrap: normal;
  }
  .log-line {
    min-height: 1.45em;
  }
  .win-btn {
    margin-block: 4px;
  }
  .log-view :global(.lvl) {
    font-weight: 600;
  }
  .log-view :global(.lvl.err) {
    color: var(--danger);
  }
  .log-view :global(.lvl.warn) {
    color: var(--warning);
  }
  .jump {
    position: absolute;
    inset-block-end: 16px;
    inset-inline-end: 24px;
    box-shadow: var(--glass-shadow);
  }
</style>
