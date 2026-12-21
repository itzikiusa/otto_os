<script lang="ts">
  import type { AthenaExecution } from '../../lib/api/types';
  import { rowMenu } from '../../lib/rowMenu';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { fmtAgo, fmtBytes, fmtMs } from './util';
  import { revisions } from './operations';

  let { history, openExecution, load, copy }: {
    history: AthenaExecution[];
    openExecution: (x: AthenaExecution) => Promise<void>;
    load: (v: string) => void;
    copy: (v: string, what: string) => Promise<void>;
  } = $props();
  const stats = $derived(revisions(history));
</script>

<p class="dim">Recent totals group identical SQL. The Saved tab tracks named revisions.</p>
<table class="hist">
  <thead><tr><th>State</th><th>Recent totals</th><th>Query</th><th class="hide-sm">Submitted</th><th class="num hide-sm">Scanned</th><th class="num hide-sm">Time</th></tr></thead>
  <tbody>
    {#each history as x (x.id)}
      {@const rev = stats.get(x.query)}
      <tr use:rowMenu class="trow" tabindex="0" onclick={() => void openExecution(x)} onkeydown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); void openExecution(x); } }} oncontextmenu={(e) => ctxMenu.show(e, [
        { label: 'Load into editor', icon: 'edit', action: () => { load(x.query); } },
        { label: 'Open result', icon: 'play', action: () => void openExecution(x) },
        { label: 'Copy SQL', icon: 'copy', action: () => void copy(x.query, 'SQL') },
        { label: 'Copy execution id', icon: 'copy', action: () => void copy(x.id, 'id') },
      ])}>
        <td><span class="st {x.state.toLowerCase()}">{x.state}</span></td>
        <td class="mono">{#if rev}{rev.measured ? fmtBytes(rev.bytes) : '—'} · {rev.measured}/{rev.runs} measured{/if}</td>
        <td class="q mono" title={x.query}>{x.query.replace(/\s+/g, ' ').slice(0, 160)}</td>
        <td class="dim hide-sm">{fmtAgo(x.submitted_at)}</td>
        <td class="num mono hide-sm">{fmtBytes(x.data_scanned_bytes)}</td>
        <td class="num mono hide-sm">{fmtMs(x.execution_ms)}</td>
      </tr>
    {/each}
  </tbody>
</table>
<style>
  .dim { color: var(--text-dim); }
  p { padding-inline: 10px; font-size: var(--fs-s); }
  .hist { width: 100%; border-collapse: collapse; font-size: var(--fs-m); }
  .hist th { position: sticky; top: 0; z-index: 1; background: var(--surface); text-align: start; font-weight: 600; font-size: var(--fs-xs); text-transform: uppercase; letter-spacing: .06em; color: var(--text-dim); padding: 6px 10px; border-bottom: 1px solid var(--border); }
  .hist td { padding: 6px 10px; border-bottom: 1px solid var(--border); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; max-width: 480px; }
  .hist .num { text-align: end; }
  .trow { cursor: pointer; }
  .trow:hover { background: var(--hover); }
  .trow:focus-visible { background: var(--surface-2); outline: none; box-shadow: inset 0 0 0 2px var(--accent-text); }
  .q { font-size: var(--fs-s); }
  .st { font-size: var(--fs-xs); font-weight: 600; padding: 1px 6px; border-radius: 999px; background: var(--surface-2); color: var(--text-dim); letter-spacing: .06em; }
  .st.succeeded { color: var(--success); background: color-mix(in srgb, var(--status-working) 16%, transparent); }
  .st.running, .st.queued { color: var(--warning); background: color-mix(in srgb, var(--status-warn) 16%, transparent); }
  .st.failed, .st.cancelled { color: var(--danger); background: color-mix(in srgb, var(--status-exited) 16%, transparent); }
  @media (max-width: 640px) { .hide-sm { display: none; } }
</style>
