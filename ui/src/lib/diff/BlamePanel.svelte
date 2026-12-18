<script module lang="ts">
  import { getDateTimeFormat } from '../intlCache';
  const BLAME_DATE_FMT = getDateTimeFormat();
</script>

<script lang="ts">
  // `git blame` for one file, shared across Git and IDE File History / Blame.
  // The daemon returns one row per RUN of consecutive lines with the run's
  // source text, so each row shows who/when next to the code itself
  // (syntax-highlighted, deferred). Clicking the commit selects it in the
  // graph (or calls `onfocuscommit` when embedded in IDE Git Log); "Blame
  // before this change" re-blames the file at the commit's parent (following
  // renames via porcelain `previous`), with Back to return.
  import type { BlameLine, BlameResp } from '../api/types';
  import { tick } from 'svelte';
  import { api, isAbortError } from '../api/client';
  import { copyWithToast } from '../clipboard';
  import { gitBridge } from './gitBridge.svelte';
  import Icon from '../components/Icon.svelte';
  import LoadState from '../components/LoadState.svelte';
  import { loadErrorText } from '../loadError';
  import Skeleton from '../components/Skeleton.svelte';
  import { TableWindow } from '../tableWindow.svelte';
  import { ensureHljs, langFromPath } from '../hl';
  import { DeferredHighlighter } from './diff-highlight.svelte';
  import { BLAME_WRAP_MAX, blameBeforeLine } from './blameAnchor';

  interface Props {
    repoId: string;
    path: string;
    /** Revision to blame; the daemon defaults to HEAD. */
    rev?: string;
    /** Omitted where the host draws its own Close (Git History's Detail pane). */
    onclose?: () => void;
    onfocuscommit?: (sha: string) => void;
    /** Line to open at (where the person was reading); default the top. */
    line?: number;
  }
  let { repoId, path, rev, onclose, onfocuscommit, line }: Props = $props();

  /** "Blame before this change" hops, newest last; empty = the props target. */
  let hops = $state.raw<{ rev: string; path: string; fromLine: number }[]>([]);
  let wrapLines = $state(false);
  /** Line number to restore after a blame hop / Back / Reset loads. */
  let pendingLine: number | null = null;
  // A new file/rev from the parent starts a fresh trail.
  $effect(() => {
    void path;
    void rev;
    hops = [];
    pendingLine = line ?? null;
  });
  const target = $derived(hops.at(-1) ?? { rev: rev ?? 'HEAD', path });
  const rootRevLabel = $derived(rev ? (rev.length === 40 ? rev.slice(0, 8) : rev) : 'HEAD');

  const hl = new DeferredHighlighter();
  let hlReady = $state(false);
  $effect(() => {
    void ensureHljs().then(() => (hlReady = true));
    return () => hl.clear();
  });
  const lang = $derived(hlReady ? langFromPath(target.path) : null);

  let blame = $state.raw<BlameResp | null>(null);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let retryRev = $state(0);

  $effect(() => {
    void retryRev;
    const id = repoId;
    const p = target.path;
    const r = target.rev;
    loading = true;
    error = null;
    // Switching files aborts the previous blame; a late response is dropped.
    const ctl = new AbortController();
    api
      .get<BlameResp>(
        `/repos/${encodeURIComponent(id)}/blame?path=${encodeURIComponent(p)}&rev=${encodeURIComponent(r)}`,
        ctl.signal,
      )
      .then((b) => {
        if (!ctl.signal.aborted) blame = b;
      })
      .catch((e: unknown) => {
        if (ctl.signal.aborted || isAbortError(e)) return;
        blame = null;
        error = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) loading = false;
      });
    return () => ctl.abort();
  });

  // Windowed: a generated or long-lived file blames to 20k+ runs, and every
  // run was a real <tr> (≈670 ms to mount). Past 400 runs only the rows in
  // view (+ overscan) render between two spacer rows (`TableWindow`).
  const tw = new TableWindow(BLAME_WRAP_MAX, 15);
  let bodyEl = $state<HTMLDivElement | undefined>();
  const lines = $derived(blame?.lines ?? []);
  /** One display row per SOURCE line (uniform height, which `TableWindow`
   *  needs); the run's commit shows on its first line only. An older daemon
   *  without `text` gets one row per run with its line range. */
  interface Row {
    run: BlameLine;
    first: boolean;
    n: string;
    lineNum: number;
    code: string | null;
  }
  const rows = $derived.by((): Row[] => {
    const out: Row[] = [];
    for (const run of lines) {
      const text = run.text ?? [];
      if (text.length === 0) out.push({ run, first: true, n: range(run.line_start, run.count), lineNum: run.line_start, code: null });
      else text.forEach((t, k) => out.push({ run, first: k === 0, n: String(run.line_start + k), lineNum: run.line_start + k, code: t }));
    }
    return out;
  });
  const win = $derived(tw.range(rows.length));
  const wrapOk = $derived(rows.length <= BLAME_WRAP_MAX); // windowed rows must stay one line tall
  $effect(() => {
    void win;
    tw.measure(bodyEl);
  });
  // ⌘F over every blame run, not just the mounted slice.
  $effect(() =>
    tw.findRows(
      () => bodyEl,
      () => rows,
      (r) => [r.n, r.first ? `${r.run.author}\n${r.run.short_sha}\n${day(r.run.at)}` : '', r.code ?? r.run.summary].join('\n'),
    ),
  );
  // A new blame starts at the preserved hop line (if any) or the top.
  $effect(() => {
    const currentBlame = blame;
    if (!currentBlame) return;
    const anchor = pendingLine;
    pendingLine = null;
    if (anchor !== null && rows.length > 0) {
      const found = rows.findIndex((r) => r.lineNum >= anchor);
      const idx = found >= 0 ? found : rows.length - 1;
      const top = Math.max(0, idx * tw.rowH - Math.round((bodyEl?.clientHeight ?? 300) / 3));
      tw.scrollTop = top;
      if (bodyEl) bodyEl.scrollTop = top;
      const targetLine = rows[idx].lineNum;
      void tick().then(() => {
        bodyEl?.querySelector<HTMLElement>(`tr[data-blame-line="${targetLine}"]`)?.scrollIntoView({ block: 'center' });
      });
    } else {
      tw.reset(bodyEl);
    }
  });
  /** Widest line range, so the gutter keeps one width while rows window in
   *  and out (auto table layout sizes columns from the MOUNTED rows only). */
  const gutterCh = $derived.by(() => {
    let max = 0;
    for (const l of lines) max = Math.max(max, l.line_start + l.count - 1);
    // Per-line numbers; a text-less (older daemon) run shows "a–b".
    return lines.some((l) => !l.text?.length) ? String(max).length * 2 + 1 : String(max).length;
  });

  function day(at: string): string {
    const d = new Date(at);
    return Number.isNaN(d.getTime()) ? '' : BLAME_DATE_FMT.format(d);
  }

  function blameBefore(l: BlameLine, lineNum: number): void {
    if (!l.previous) return;
    pendingLine = blameBeforeLine(l, lineNum);
    hops = [...hops, { rev: l.previous.sha, path: l.previous.path, fromLine: lineNum }];
  }

  function hopBack(): void {
    const last = hops.at(-1);
    if (!last) return;
    pendingLine = last.fromLine;
    hops = hops.slice(0, -1);
  }

  function resetToHead(): void {
    if (hops.length === 0) return;
    pendingLine = hops[0].fromLine;
    hops = [];
  }

  function copySha(e: MouseEvent, l: BlameLine): void {
    e.stopPropagation();
    const val = e.shiftKey ? l.sha : l.short_sha;
    void copyWithToast(val, e.shiftKey ? 'full commit SHA' : 'commit SHA');
  }

  function focusCommit(sha: string): void {
    if (onfocuscommit) onfocuscommit(sha);
    else gitBridge.focusCommit(repoId, sha);
  }

  /** "12" for a single line, "12–15" for a run. */
  function range(start: number, count: number): string {
    return count > 1 ? `${start}–${start + count - 1}` : `${start}`;
  }
</script>

<section class="bl" aria-label="Blame">
  <header class="bl-head">
    <Icon name="user" size={13} />
    <span class="bl-title mono" title={target.path}>{target.path}</span>
    {#if blame}<span class="chip mono">{blame.rev.length === 40 ? blame.rev.slice(0, 8) : blame.rev}</span>{/if}
    {#if hops.length > 0}
      <span class="chip" title="Blame history depth ({hops.length} {hops.length === 1 ? 'hop' : 'hops'} back)">Hop {hops.length}</span>
    {/if}
    <span class="grow"></span>
    {#if hops.length > 0}
      <button
        type="button"
        class="btn small ghost"
        onclick={hopBack}
        title="Back to the previous blame revision"
        aria-label="Back to the previous blame revision"
      >
        <Icon name="undo" size={12} /> Back
      </button>
      <button
        type="button"
        class="btn small ghost"
        onclick={resetToHead}
        title="Reset blame back to {rootRevLabel}"
        aria-label="Reset blame back to {rootRevLabel}"
      >
        Reset to {rootRevLabel}
      </button>
    {/if}
    <button
      type="button"
      class="icon-btn bl-wrap"
      aria-pressed={wrapLines && wrapOk}
      disabled={!wrapOk}
      onclick={() => (wrapLines = !wrapLines)}
      title={!wrapOk ? `Wrapping is off past ${BLAME_WRAP_MAX} lines, where rows are windowed` : wrapLines ? 'Long lines wrap — click to scroll horizontally' : 'Long lines scroll horizontally — click to wrap'}
      aria-label={wrapLines ? 'Disable line wrapping' : 'Wrap long lines'}
    >
      <Icon name="wrap" size={13} />
    </button>
    {#if onclose}
      <button type="button" class="icon-btn" onclick={onclose} aria-label="Close blame" title="Close blame">
        <Icon name="x" size={14} />
      </button>
    {/if}
  </header>

  <div class="bl-body" bind:this={bodyEl} bind:clientHeight={tw.viewH} onscroll={tw.onscroll}>
    {#if loading}
      <div class="bl-pad"><Skeleton rows={6} height={22} /></div>
    {:else if error}
      <div class="bl-pad"><LoadState what="blame" {error} empty onretry={() => retryRev++} variant="compact" /></div>
    {:else if !blame || lines.length === 0}
      <p class="bl-msg">Nothing to blame — the file is empty at this revision.</p>
    {:else}
      <table class="bl-table" class:wrap={wrapLines && wrapOk} style="--bl-gutter:{gutterCh}ch">
        <tbody>
          {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style="height:{win.top}px"></td></tr>{/if}
          {#each rows.slice(win.start, win.end) as r, j (`${r.run.sha}-${r.n}-${win.start + j}`)}
            {@const l = r.run}
            <tr class:bl-run-start={r.first} data-blame-line={r.lineNum}>
              <td class="bl-gutter mono">{r.n}</td>
              <td class="bl-who">
                {#if r.first}
                  <button
                    type="button"
                    class="bl-commit"
                    onclick={() => focusCommit(l.sha)}
                    title={l.summary}
                  >
                    <span class="bl-author">{l.author}</span>
                    <span class="mono bl-sha">{l.short_sha}</span>
                    <span class="bl-date">{day(l.at)}</span>
                  </button>
                {/if}
              </td>
              <td class="bl-act">
                {#if r.first}
                  <span class="bl-act-row">
                    <button
                      type="button"
                      class="icon-btn bl-before"
                      onclick={(e) => copySha(e, l)}
                      title="Copy SHA ({l.short_sha}) — Shift-click for full SHA"
                      aria-label="Copy commit SHA {l.short_sha}"
                    >
                      <Icon name="copy" size={12} />
                    </button>
                    {#if l.previous}
                      <button
                        type="button"
                        class="icon-btn bl-before"
                        onclick={() => blameBefore(l, r.lineNum)}
                        title="Blame before this change ({l.short_sha}^)"
                        aria-label="Blame before this change ({l.short_sha})"
                      >
                        <Icon name="clock" size={12} />
                      </button>
                    {/if}
                  </span>
                {/if}
              </td>
              {#if r.code === null}
                <td class="bl-code bl-summary" title={l.summary}>{l.summary}</td>
              {:else}
                <td class="bl-code mono" title={l.summary}>{@html hl.html(r.code, lang)}</td>
              {/if}
            </tr>
          {/each}
          {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="4" style="height:{win.bottom}px"></td></tr>{/if}
        </tbody>
      </table>
    {/if}
  </div>
</section>

<style>
  .bl {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--surface);
    border-inline-start: 1px solid var(--border);
  }
  .bl-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
  }
  .bl-title {
    font-size: var(--fs-s);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bl-wrap[aria-pressed='true'] {
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .grow {
    flex: 1;
  }
  .bl-body {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .bl-pad {
    padding: 10px;
  }
  .bl-msg {
    padding: 14px 12px;
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .bl-table {
    width: max-content;
    min-width: 100%;
    border-collapse: collapse;
    font-size: var(--fs-xs);
  }
  .bl-table.wrap {
    width: 100%;
    table-layout: auto;
  }
  .bl-table tr:hover {
    background: var(--hover);
  }
  .tw-spacer td {
    padding: 0;
    border: 0;
  }
  .bl-gutter {
    width: 1%;
    min-width: var(--bl-gutter);
    box-sizing: content-box;
    white-space: nowrap;
    padding: 1px 8px;
    color: var(--text-dim);
    text-align: end;
    vertical-align: top;
    border-inline-end: 1px solid var(--border);
  }
  .bl-who {
    width: 1%;
    white-space: nowrap;
    padding: 0 8px;
    vertical-align: top;
  }
  .bl-commit {
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-xs);
    padding: 1px 0;
    cursor: pointer;
  }
  .bl-commit:hover .bl-sha {
    color: var(--accent-text);
  }
  .bl-sha,
  .bl-date {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .bl-table tr.bl-run-start td {
    border-block-start: 1px solid var(--border);
  }
  .bl-act {
    width: 1%;
    white-space: nowrap;
    padding: 1px 2px;
    vertical-align: top;
  }
  .bl-act-row {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .bl-before {
    opacity: 0.6;
  }
  .bl-before:hover,
  .bl-before:focus-visible {
    opacity: 1;
  }
  .bl-code {
    padding: 1px 8px;
    vertical-align: top;
    color: var(--text);
    white-space: pre;
  }
  .bl-table.wrap .bl-code {
    white-space: pre-wrap;
    word-break: break-word;
    overflow-wrap: anywhere;
  }
  .bl-summary {
    color: var(--text-dim);
    font-family: inherit;
  }
</style>
