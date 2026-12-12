<script lang="ts">
  // The footer's Usage button as a meter for the focused thread's agent: its
  // tightest plan window ("5h 62%" used), warning at ≥ 80 %, danger at ≥ 95 %.
  // When only some model groups are at their limit the meter reads the
  // tightest window that can still run, tagged "partial" (never a blanket
  // 100 %). Click (or hover) shows every provider's model groups split into
  // At limit / Available, with Open Usage. No fresh numbers: the plain icon.
  // Lazy (threadLazy.svelte.ts): the Usage wording stays out of the Threads chunk.
  import { onMount } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { limitsBreakdown, providerMeter } from '../usage/limitsText'; // ui-guards: allow — the Usage page's own wording for the same numbers
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { UsageView } from './threadLazy.svelte';
  import { threadsChrome } from './threadsChrome.svelte';
  import { threads } from './threadsStore.svelte';

  // The Agents inbox passes its focused session (provider + `meta.account_id`) and opens the Usage page.
  // `quiet`: no numbers → nothing (the Threads list's footer then hides; Usage is in its ⋯).
  type Focus = { provider: string; meta?: Record<string, unknown> | null };
  let { session: forSession, onopen, quiet = false }: { session?: Focus | null; onopen?: () => void; quiet?: boolean } = $props();
  onMount(() => limits.mount());
  const focus = $derived.by((): Focus | null => {
    if (forSession !== undefined) return forSession;
    const id = threads.focusedSessionId;
    if (!id || threads.newDraftMode) return null;
    return runtimeThreads.get(id) ?? ws.getSession(id) ?? null;
  });
  // The login the session runs on: its named account, else the CLI's default.
  const accountId = $derived(typeof focus?.meta?.account_id === 'string' ? focus.meta.account_id : null);
  const meter = $derived(focus && limits.data ? providerMeter(limits.data.accounts, focus.provider, limits.data.stale_after_secs, limits.now, accountId) : null);
  const breakdown = $derived(limits.data ? limitsBreakdown(limits.data.accounts, limits.data.stale_after_secs, limits.now) : null);
  function openUsage(): void {
    if (onopen) onopen();
    else threadsChrome.sheet = 'usage';
  }
  const hasBreakdown = $derived(
    !!breakdown && (breakdown.atLimit.length > 0 || breakdown.stale.length > 0 || breakdown.available.length > 1),
  );
  /** Hover text: focused provider windows (with reset times) + cross-provider breakdown when multiple/partial. */
  const tooltip = $derived.by(() => {
    if (!meter) return '';
    const b = breakdown;
    if (!hasBreakdown || !b) return [...meter.lines, 'Click to open Usage'].join('\n');
    const part = (head: string, rows: { who: string; detail: string }[]): string[] =>
      rows.length ? [head, ...rows.map((r) => `  ${r.who} — ${r.detail}`)] : [];
    const rows = [...part('At limit', b.atLimit), ...part('Available', b.available), ...part('Older readings', b.stale)];
    return [...meter.lines, '', ...rows, 'Click for the breakdown'].join('\n');
  });
  function showBreakdown(e: MouseEvent): void {
    const b = breakdown;
    if (!hasBreakdown || !b) return openUsage();
    const items: MenuItem[] = [];
    const section = (head: string, icon: string, rows: { who: string; detail: string }[]): void => {
      if (!rows.length) return;
      if (items.length) items.push({ separator: true });
      items.push({ label: head, disabled: true });
      for (const r of rows) items.push({ label: r.who, hint: r.detail, icon, action: openUsage });
    };
    section('At limit', 'warning', b.atLimit);
    section('Available', 'check', b.available);
    section('Older readings', 'clock', b.stale);
    items.push({ separator: true }, { label: 'Open Usage', icon: 'chart', action: openUsage });
    ctxMenu.showAt(e.currentTarget as HTMLElement, items);
  }
</script>

{#if meter}
  <button
    type="button"
    class="th-meter {meter.tone}"
    aria-haspopup={hasBreakdown ? 'menu' : undefined}
    aria-label="Usage: {meter.partial ? `${meter.atLimit.join(', ')} at limit; others available, ` : ''}{meter.short} window {meter.used}% used. Show usage breakdown"
    title={tooltip}
    data-testid="threads-open-usage"
    data-partial={meter.partial || undefined}
    onpointerenter={() => UsageView.prefetch()}
    onclick={showBreakdown}
  >
    <span>{meter.short}</span>
    <span class="th-meter-bar" aria-hidden="true"><span class="th-meter-fill" style:inline-size="{Math.min(100, meter.used)}%"></span></span>
    <span class="th-meter-pct" data-testid="threads-usage-meter">{meter.used}%</span> used
    {#if meter.partial}<span class="th-meter-partial" data-testid="threads-usage-partial">partial</span>{/if}
  </button>
{:else if !quiet}
  <button
    type="button"
    class="icon-btn"
    aria-label="Usage statistics"
    title="Usage statistics"
    data-testid="threads-open-usage"
    onpointerenter={() => UsageView.prefetch()}
    onclick={() => (onopen ? onopen() : (threadsChrome.sheet = 'usage'))}
  >
    <Icon name="chart" size={14} />
  </button>
{/if}

<style>
  .th-meter {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-3);
    min-block-size: 28px;
    padding-inline: var(--sp-3);
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
    cursor: pointer;
  }
  .th-meter:hover {
    background: var(--hover);
    color: var(--text);
  }
  .th-meter-bar {
    inline-size: 36px;
    block-size: 4px;
    border-radius: var(--radius-s);
    background: var(--surface-3);
    overflow: hidden;
  }
  .th-meter-fill {
    display: block;
    block-size: 100%;
    background: var(--text-dim);
  }
  .th-meter.warning {
    color: var(--warning);
  }
  .th-meter.warning .th-meter-fill {
    background: var(--warning);
  }
  .th-meter-partial {
    font-size: var(--fs-xs);
    padding-inline: var(--sp-2);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
  }
  .th-meter.danger {
    color: var(--danger);
  }
  .th-meter.danger .th-meter-fill {
    background: var(--danger);
  }
  @media (hover: none), (pointer: coarse) {
    .th-meter {
      min-block-size: var(--hit-min);
    }
  }
</style>
