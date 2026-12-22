<script lang="ts">
  // A run's checks as evidence (shared run monitoring): status as glyph + word,
  // what the check proves, the command (mono, one line, full text on expand),
  // exit code, duration, and who ran it — "Run by Otto" only when the daemon
  // ran it, else "Run by the agent, observed by Otto". A check that failed
  // before this change says so; a blocked one says why. Expanding a row shows
  // the full command and the output tail. Wide content scrolls inside the
  // table's own box, never the page.
  import { tick } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import Icon from '../Icon.svelte';
  import StatusGlyph from '../StatusGlyph.svelte';
  import Badge from '../Badge.svelte';
  import { checkRunBy, checkWord, formatDuration, type RunCheck } from './runFormat';

  interface Props {
    checks: readonly RunCheck[];
    /** aria-label of the table. */
    label?: string;
    /** What a check proves (its criterion's text), when known. */
    proves?: (c: RunCheck) => string | null;
    /** A check to expand and bring into view (e.g. from a criterion's link). */
    focusId?: string | null;
    /** A check that starts expanded, without moving the page to it. */
    openId?: string | null;
    testid?: string;
  }
  let { checks, label = 'Checks', proves, focusId = null, openId = null, testid }: Props = $props();
  const open = new SvelteSet<string>();
  let root = $state<HTMLElement | null>(null);

  $effect(() => {
    if (openId) open.add(openId);
  });
  $effect(() => {
    const id = focusId;
    if (!id) return;
    open.add(id);
    void tick().then(() => root?.querySelector<HTMLElement>(`[data-check="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest' }));
  });
  function toggle(id: string): void {
    if (open.has(id)) open.delete(id);
    else open.add(id);
  }
</script>

<div class="evidence" bind:this={root} data-testid={testid ?? 'evidence-table'}>
  <table aria-label={label}>
    <thead>
      <tr>
        <th scope="col" class="c-status">Status</th>
        <th scope="col">Check</th>
        <th scope="col" class="c-cmd">Command</th>
        <th scope="col" class="c-num">Exit</th>
        <th scope="col" class="c-num">Time</th>
      </tr>
    </thead>
    <tbody>
      {#each checks as c (c.id)}
        {@const w = checkWord(c.status)}
        {@const what = proves?.(c) ?? null}
        {@const expanded = open.has(c.id)}
        <tr class="ev-row" class:focused={c.id === focusId} data-check={c.id} data-status={c.status}>
          <td class="c-status">
            <span class="ev-status {w.tone}"><StatusGlyph status={w.glyph} size={14} />{w.word}</span>
          </td>
          <td class="c-check">
            <button type="button" class="ev-title" aria-expanded={expanded} onclick={() => toggle(c.id)}>
              <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
              <span dir="auto">{c.title}</span>
            </button>
            <span class="ev-sub">
              {#if what}<span dir="auto">Proves: {what}</span>{/if}
              <span>{checkRunBy(c)}</span>
              {#if c.preexisting}<Badge tone="neutral" label="Failing before this change" />{/if}
            </span>
            {#if c.blocked_reason}<span class="ev-blocked" dir="auto">Blocked: {c.blocked_reason}</span>{/if}
          </td>
          <td class="c-cmd">
            {#if c.command}<code class="ev-cmd mono" dir="ltr" title={c.command}>{c.command}</code>{:else}<span class="ev-dim">{c.kind === 'manual' ? 'Read in the code' : c.kind === 'screenshot' ? 'Screenshot' : '—'}</span>{/if}
          </td>
          <td class="c-num">{c.exit_code ?? '—'}</td>
          <td class="c-num">{c.duration_secs == null ? '—' : formatDuration(c.duration_secs)}</td>
        </tr>
        {#if expanded}
          <tr class="ev-detail">
            <td colspan="5">
              {#if c.command}<div class="ev-label">Command</div><pre class="ev-pre mono" dir="ltr">{c.command}</pre>{/if}
              <div class="ev-label">Output</div>
              {#if c.output_tail}<pre class="ev-pre mono" dir="ltr">{c.output_tail}</pre>{:else}<p class="ev-dim">No output was recorded.</p>{/if}
            </td>
          </tr>
        {/if}
      {/each}
    </tbody>
  </table>
</div>

<style>
  .evidence {
    overflow-x: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  table {
    inline-size: 100%;
    /* A phone scrolls the table inside its box rather than crushing the columns. */
    min-inline-size: 600px;
    border-collapse: collapse;
    font-size: var(--fs-m);
  }
  th {
    text-align: start;
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
    padding: var(--sp-3) var(--sp-5);
    border-block-end: 1px solid var(--border);
    white-space: nowrap;
  }
  td {
    padding: var(--sp-4) var(--sp-5);
    border-block-end: 1px solid var(--separator);
    vertical-align: top;
  }
  tbody tr:last-child td {
    border-block-end: 0;
  }
  .ev-row.focused {
    background: var(--accent-faint);
  }
  .c-status {
    white-space: nowrap;
    inline-size: 1%;
  }
  .c-num {
    white-space: nowrap;
    text-align: end;
    font-variant-numeric: tabular-nums;
    inline-size: 1%;
  }
  .c-cmd {
    max-inline-size: 320px;
  }
  .ev-status {
    display: inline-flex;
    gap: var(--sp-3);
    align-items: center;
    color: var(--text-dim);
  }
  .ev-status.success {
    color: var(--success);
  }
  .ev-status.danger {
    color: var(--danger);
  }
  .ev-status.warning {
    color: var(--warning);
  }
  .ev-title {
    display: inline-flex;
    gap: var(--sp-2);
    align-items: center;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    font: inherit;
    font-weight: 500;
    text-align: start;
    cursor: pointer;
  }
  .ev-title:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 2px;
    border-radius: var(--radius-s);
  }
  .ev-sub {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2) var(--sp-4);
    align-items: center;
    margin-block-start: var(--sp-2);
    padding-inline-start: var(--sp-6);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ev-blocked {
    display: block;
    margin-block-start: var(--sp-2);
    padding-inline-start: var(--sp-6);
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .ev-cmd {
    display: block;
    max-inline-size: 320px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: var(--fs-s);
  }
  .ev-dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
    margin: 0;
  }
  .ev-detail td {
    background: var(--bg);
  }
  .ev-label {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin-block: var(--sp-2);
  }
  .ev-pre {
    margin: 0 0 var(--sp-4);
    padding: var(--sp-4) var(--sp-5);
    background: var(--surface-2);
    color: var(--text);
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    white-space: pre-wrap;
    word-break: break-word;
    max-block-size: 320px;
    overflow: auto;
  }
</style>
