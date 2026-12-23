<script lang="ts">
  // "What’s left" — the top of the Usage page: every provider login's plan
  // limits (GET /usage/limits) and every spend cap in one list, the one
  // closest to running out first. Editing a cap opens the budgets sheet.
  import { announceShown } from '../../lib/announce.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import { router } from '../../lib/router.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import { ws, SCRATCH_WORKSPACE_ID } from '../../lib/stores/workspace.svelte';
  import BudgetLine from './BudgetLine.svelte';
  import LoginLines from './LoginLines.svelte';
  import { isStale } from './limitsText';
  import { outageTime } from './usageHealth';
  import { budgetHeadsUp } from './usageOutlook';
  import { budgetRank, loginRank, worstFirst } from './whatsLeft';

  let { admin }: { admin: boolean } = $props();

  // One shared poller (lib/stores/usageLimits.svelte.ts) — the Threads sidebar's meter reads it too.
  const data = $derived(limits.data);
  const now = $derived(limits.now);
  const staleAfter = $derived(data?.stale_after_secs ?? 1800);
  const budgets = $derived(admin ? usage.budgets : null);
  const budgetsStale = $derived(!!usage.budgetsError);
  const unavailable = $derived(budgets?.spend_unavailable === true);
  type BudgetRow = NonNullable<typeof budgets>['rows'][number];
  const wsName = (id: string): string => ws.workspaceById.get(id)?.name ?? (id === SCRATCH_WORKSPACE_ID ? (ws.scratch?.name ?? 'Scratch') : id);
  const budgetName = (r: BudgetRow): string => (r.scope === 'workspace' ? wsName(r.key) : (r.label ?? r.key));

  const rows = $derived([
    ...(data?.accounts ?? []).map((login) => {
      const stale = isStale(login, staleAfter, now);
      return { key: login.key, login, budget: null, stale, rank: loginRank(login, stale, now) };
    }),
    ...(budgets?.rows ?? []).map((budget) => ({
      key: `budget:${budget.scope}:${budget.key}`, login: null, budget, stale: budgetsStale, rank: budgetRank(budget, unavailable),
    })),
  ].sort(worstFirst));
  const CAP = 12;
  let all = $state(false);
  const shown = $derived(all ? rows : rows.slice(0, CAP));
  const headsUp = $derived(budgets && !budgetsStale && !unavailable ? budgetHeadsUp(budgets.rows, (r) => budgetName(r as BudgetRow)).map((h) => h.text).join('. ') : '');
  const budgetsAt = $derived(usage.budgetsAt && Math.abs(usage.budgetsAt) <= 8.64e15 ? outageTime(new Date(usage.budgetsAt).toISOString()) : '');
</script>

<section class="limits" aria-labelledby="usage-limits-title" data-testid="usage-remaining">
  <h2 id="usage-limits-title">What’s left</h2>
  {#if headsUp}<p class="sr-only" use:announceShown={headsUp}>{headsUp}</p>{/if}
  {#if data?.save_pending}
    <p class="aside warn" use:announceShown={'Latest limits aren’t saved. Otto will retry on the next refresh.'}>Latest limits aren’t saved. Otto will retry on the next refresh.</p>
  {/if}
  <!-- A failed refresh keeps the last answer under LoadState's "Couldn’t refresh" bar. -->
  <LoadState what="remaining limits" variant="compact" rows={3} loading={limits.loading} error={limits.error} empty={!rows.length} onretry={() => void limits.refresh()}>
    {#snippet emptyView()}{/snippet}
    <ul class="left-list">
      {#each shown as r (r.key)}
        {#if r.login}
          <li class="acct" data-testid="limits-row-{r.key}" data-status={r.stale ? 'stale' : r.login.status}><LoginLines login={r.login} stale={r.stale} {now} /></li>
        {:else if r.budget && budgets}
          <li><BudgetLine row={r.budget} name={budgetName(r.budget)} windowDays={budgets.config.window_days} {unavailable} stale={r.stale} /></li>
        {/if}
      {/each}
    </ul>
    {#if rows.length > CAP}
      <button class="btn small ghost" aria-expanded={all} onclick={() => (all = !all)}>{all ? 'Show fewer' : `Show all ${rows.length}`}</button>
    {/if}
  </LoadState>
  {#if data && data.accounts.length === 0}
    <EmptyState
      variant="panel"
      icon="gauge"
      headingLevel={3}
      title="No provider logins yet"
      body="Run a Codex session, or add a subscription account in Settings ▸ Providers. Its remaining limits show here."
      actionLabel="Open Providers"
      actionKind="secondary"
      onaction={() => router.go('settings/providers')}
    />
  {/if}
  {#if admin}
    {#if usage.budgetsError}
      <LoadState what="budgets" variant="compact" error={usage.budgetsError} empty={!budgets?.rows.length} onretry={() => void usage.loadBudgets()} />
      {#if budgets?.rows.length && budgetsAt}<p class="aside warn" data-testid="budget-stale">Budgets last updated {budgetsAt}</p>{/if}
    {:else if budgets?.rows.length}
      {#if unavailable}<p class="aside warn">Spend unavailable: the usage engine couldn’t report spend for this window.</p>{/if}
      {#if budgets.config.enforce}
        <p class="aside">{budgets.config.block_on_exceed ? 'Budgets are enforced: new work in an over-budget scope is refused.' : 'Budgets are enforced as a warning: over-budget scopes are flagged, not blocked.'}</p>
      {/if}
    {/if}
  {/if}
</section>

<style>
  .limits {
    container-type: inline-size;
    font-variant-numeric: tabular-nums;
    min-inline-size: 0;
  }
  h2 { margin: 0 0 var(--sp-3); font-size: var(--fs-l); font-weight: 600; }
  .left-list { list-style: none; margin: 0; padding: 0; }
  /* One grid for every login and budget; each line below it is a subgrid. */
  .left-list {
    display: grid;
    grid-template-columns: minmax(130px, 200px) minmax(60px, 110px) minmax(80px, 1fr) minmax(110px, 160px) minmax(0, 1fr) fit-content(260px);
    column-gap: var(--sp-5);
  }
  .left-list > li {
    display: grid;
    grid-column: 1 / -1;
    grid-template-columns: subgrid;
    border-block-end: 1px solid var(--separator);
    min-inline-size: 0;
  }
  @container (max-width: 720px) {
    .left-list, .left-list > li { display: block; }
  }
  .aside { margin: var(--sp-3) 0 0; font-size: var(--fs-s); color: var(--text-dim); }
  .warn { color: var(--warning); }
</style>
