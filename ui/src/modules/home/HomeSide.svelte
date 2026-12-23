<script lang="ts">
  // The quiet column beside Home's list: what works, what comes next and what
  // is left of the plan limits. It never asks for anything, and a group with
  // nothing to say is not drawn. It is part of Home's page, not a side pane.
  import { leftPercent, limitsLeft, LOW_LEFT_PERCENT } from '../../lib/limitsLeft';
  import { auth } from '../../lib/stores/auth.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import { nowMinute } from '../../lib/stores/now.svelte';
  import { providerName } from '../../lib/uiCommands/frames';
  import { router } from '../../lib/router.svelte';
  import HomeRow from './HomeRow.svelte';
  import { dayTime, workingDetail } from './homeText';
  import { filterWork, today } from './today.svelte';

  const ROWS = 5;
  const LIMITS = 3;
  const working = $derived(filterWork(today.running, today.view === 'now' ? today.workQuery : ''));
  const next = $derived(today.upNext);
  // The shell reads the limits now and then for the sidebar (planLeftLive);
  // Home shows that reading and asks for none of its own.
  const left = $derived(auth.can('usage', 'view') ? limitsLeft(limits.data, nowMinute()).slice(0, LIMITS) : []);
  /** The login's name, only where a provider has more than one. */
  function limitName(l: (typeof left)[number]): string {
    const several = left.some((x) => x.provider === l.provider && x.account !== l.account);
    return `${providerName(l.provider)}${several ? ` ${l.account}` : ''}, ${l.window.toLowerCase()}`;
  }
  const limitTone = (n: number): string => (n < 10 ? 'danger' : n < LOW_LEFT_PERCENT ? 'warning' : '');
</script>

{#snippet more(id: 'running' | 'next', count: number)}
  {#if count > ROWS}
    <button type="button" class="more" aria-expanded={!!today.expanded[id]} onclick={() => (today.expanded[id] = !today.expanded[id])}>
      {today.expanded[id] ? 'Show less' : `${count - ROWS} more`}
    </button>
  {/if}
{/snippet}

{#if working.length || next.length || left.length}
  <aside aria-label="Working, next and limits">
    {#if working.length}
      <section data-card="running" aria-labelledby="home-running">
        <h3 id="home-running">Working</h3>
        {#each working.slice(0, today.expanded.running ? undefined : ROWS) as r (r.id)}
          <HomeRow icon="live" tone={r.tone === 'warning' ? 'warning' : ''} title={r.title} detail={workingDetail(r, providerName, today.tasks[r.id.replace(/^thread:/, '')])} testid="home-row-{r.id}" onclick={r.open} />
        {/each}
        {@render more('running', working.length)}
      </section>
    {/if}
    {#if next.length}
      <section data-card="next" aria-labelledby="home-next">
        <h3 id="home-next">Next</h3>
        {#each next.slice(0, today.expanded.next ? undefined : ROWS) as r (r.id)}
          <HomeRow icon="clock" title={r.title} detail="{r.at ? `${dayTime(r.at, nowMinute())}, ` : ''}scheduled task" testid="home-row-{r.id}" onclick={r.open} />
        {/each}
        {@render more('next', next.length)}
      </section>
    {/if}
    {#if left.length}
      <section data-card="limits" aria-labelledby="home-limits">
        <h3 id="home-limits">Limits</h3>
        {#each left as l (l.id)}
          <button type="button" class="limit" title="Open Usage" onclick={() => router.go('usage')}>
            <span class="limit-top">
              <span class="ellipsis" dir="auto">{limitName(l)}</span>
              <span class="limit-left {limitTone(l.left)}">{leftPercent(l.left)} left</span>
            </span>
            <span class="track" aria-hidden="true"><span class="fill {limitTone(l.left)}" style:inline-size="{Math.min(100, Math.max(1, l.left))}%"></span></span>
          </button>
        {/each}
      </section>
    {/if}
  </aside>
{/if}

<style>
  section + section { margin-block-start: var(--sp-8); }
  h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .limit {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-4) 0;
    inline-size: 100%;
    min-inline-size: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    text-align: start;
    cursor: pointer;
  }
  .limit:hover .limit-top > :first-child { text-decoration: underline; text-underline-offset: 3px; text-decoration-color: var(--border-strong); }
  .limit-top { display: flex; justify-content: space-between; gap: var(--sp-4); min-inline-size: 0; font-size: var(--fs-s); }
  .limit-left { flex: none; font-weight: 600; font-variant-numeric: tabular-nums; }
  .limit-left.warning { color: var(--warning); }
  .limit-left.danger { color: var(--danger); }
  .track { overflow: hidden; block-size: 4px; border-radius: 2px; background: var(--surface-3); }
  .fill { display: block; block-size: 100%; border-radius: 2px; background: var(--text-dim); }
  .fill.warning { background: var(--warning); }
  .fill.danger { background: var(--danger); }
  .more { padding: var(--sp-4) 0; border: 0; background: none; color: var(--accent-text); font: inherit; font-size: var(--fs-s); cursor: pointer; }
  @media (pointer: coarse) {
    .limit, .more { min-block-size: 44px; }
  }
</style>
