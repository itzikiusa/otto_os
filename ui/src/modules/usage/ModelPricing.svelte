<script lang="ts">
  import type { ModelUsage } from '../../lib/api/types/usage';
  import { formatCount, formatUsd } from '../../lib/metric-format';
  import { accountKey, basisText, compareCards, modelKey, priceRows, priceTotals, weeklyEffects } from './pricing';

  let { models, calendar }: { models: ModelUsage[]; calendar: string[] } = $props();
  let open = $state(false);
  let account = $state('');
  let alias = $state('');
  let replacement = $state('');
  let reverse = $state(false);
  const all = $derived(open ? priceRows(models) : []);
  const accounts = $derived(new Map(all.map(r => [accountKey(r), r.model.provider + ' · ' + (r.slice.account_id || 'Unknown account')])));
  const selected = $derived(accounts.has(account) ? account : '');
  const rows = $derived(selected ? all.filter(r => accountKey(r) === selected) : all);
  const totals = $derived(priceTotals(rows));
  const historicalDates = $derived([...new Set(rows.map(r => r.slice.priced_as_of).filter(Boolean))].sort());
  const originals = $derived([...new Set(rows.map(r => r.model))]);
  const weekly = $derived(weeklyEffects(rows, calendar));
  const dates = $derived(models.find(m => m.rate_cards?.length)?.rate_cards?.map(c => c.date) ?? []);
  const first = $derived(dates[reverse ? 1 : 0]);
  const last = $derived(dates[reverse ? 0 : 1]);
  const aliases = $derived(new Map(rows.filter(r => r.slice.price_basis === 'fallback').map(r => [modelKey(r.model), r.model])));
  const source = $derived(aliases.get(alias) ?? aliases.values().next().value);
  const targets = $derived(source ? models.filter(m => m.rate_cards?.some(c => !c.fallback)) : []);
  const target = $derived(source && alias === modelKey(source) ? targets.find(m => modelKey(m) === replacement) : undefined);
  const quote = $derived(compareCards(rows, first, last, source ? modelKey(source) : '', target));
  const signed = (n: number) => Math.abs(n) < 1e-8 ? '$0' : (n > 0 ? '+' : '') + formatUsd(n);
  const count = (n: number | null) => n === null ? '—' : formatCount(Math.round(n));
</script>

<details bind:open class="pricing" data-testid="usage-model-pricing">
  <summary>Pricing, cache savings and weekly change</summary>
  {#if open}
    <div class="scope">
      <label>Account
        <select class="input" value={selected} onchange={e => { account = e.currentTarget.value; alias = ''; replacement = ''; }}>
          <option value="">All matching accounts</option>
          {#each accounts as [id, label] (id)}<option value={id}>{label}</option>{/each}
        </select>
      </label>
      <strong>{totals.bases.size === 1 && totals.bases.has('unknown') && !totals.total ? '—' : formatUsd(totals.total)} historical total</strong>
    </div>
    <p role="status">{basisText(rows, formatUsd)}</p>
    {#if historicalDates.length}
      <details>
        <summary>Original rate dates · {historicalDates.join(', ')}</summary>
        <p class="dim">USD per million tokens · input / output / cache read / 5 min write / 1 hr write</p>
        {#each originals.slice(0, 50) as m (modelKey(m))}
          {#each (m.rate_cards ?? []).filter(c => historicalDates.includes(c.date)) as card (card.date)}
            <p>{m.model || 'Unknown'} · {card.date}{card.fallback ? ' fallback' : ''} · {card.rates.join(' / ')}</p>
            {#if card.long_rates}<p class="dim">Above 100,000 prompt tokens · {card.long_rates.join(' / ')}</p>{/if}
          {/each}
        {/each}
        {#if originals.length > 50}<p class="dim">Search models to narrow the first 50 shown here.</p>{/if}
        {#if historicalDates.some(date => !dates.includes(date))}<p class="dim">Some older cards are unavailable.</p>{/if}
      </details>
    {/if}
    {#each totals.billing as [mode, b] (mode)}
      <p>
        {#if mode === 'subscription'}
          Subscription · {formatCount(b.tokens)} tokens · {formatUsd(b.usd)} usage value, separate from the plan fee
        {:else if mode === 'api'}
          Metered API · {formatCount(b.tokens)} tokens · {b.supplied ? formatUsd(b.recorded) + ' recorded' : 'No recorded charges'} · {formatUsd(b.usd - b.recorded)} other usage value
        {:else}
          Unknown billing · {formatCount(b.tokens)} tokens · {b.usd || b.supplied ? formatUsd(b.usd) + ' usage value' : 'Price unavailable'}
        {/if}
      </p>
    {/each}

    {#if dates.length > 1}
      <div class="scope divider">
        <strong>Rate cards</strong>
        <label>Compare
          <select class="input" value={reverse ? 'reverse' : 'forward'} onchange={e => reverse = e.currentTarget.value === 'reverse'}>
            <option value="forward">{dates[0]} to {dates[1]}</option>
            <option value="reverse">{dates[1]} to {dates[0]}</option>
          </select>
        </label>
      </div>
      {#if source && targets.length}
        <div class="scope">
          <label>Fallback model
            <select class="input" value={modelKey(source)} onchange={e => { alias = e.currentTarget.value; replacement = ''; }}>
              {#each aliases as [id, m] (id)}<option value={id}>{m.provider} · {m.model || 'Unknown'}</option>{/each}
            </select>
          </label>
          <label>Try rates from
            <select class="input" value={target ? modelKey(target) : ''} onchange={e => { alias = source ? modelKey(source) : ''; replacement = e.currentTarget.value; }}>
              <option value="">Keep fallback</option>
              {#each targets as m (modelKey(m))}<option value={modelKey(m)}>{m.provider} · {m.model}</option>{/each}
            </select>
          </label>
        </div>
      {/if}
      <div role="status">
        {#if quote.included}
          <p>Same tokens at {first} <strong>{formatUsd(quote.earlier)}</strong> · {last} <strong>{formatUsd(quote.later)}</strong> ({signed(quote.later - quote.earlier)})</p>
          {#if target}<p>Mapping impact at {last} · {signed(quote.impact)} against the original fallback</p>{/if}
          <p>Cache reads saved ≈ {formatUsd(quote.readSavings)} at {last} rates. Extra write cost ≈ {formatUsd(quote.writePremium)}. Prompt size held constant.</p>
        {:else}
          <p>No comparable token prices.</p>
        {/if}
        <p class="dim">Preview only · {quote.included} {quote.included === 1 ? 'event' : 'events'} included · {quote.fallback} at fallback rates · {quote.excluded} without a price or token count. Historical values stay unchanged.</p>
      </div>
    {:else}
      <p class="dim">Rate cards unavailable for this report.</p>
    {/if}

    <p class="divider"><strong>Weekly change</strong></p>
    {#if weekly}
      <p>{weekly.days[0]}–{weekly.days[6]} · {weekly.observed[0]}/7 days observed · {weekly.observed[0] ? formatUsd(weekly.totals[0]) : '—'}</p>
      <p>{weekly.days[7]}–{weekly.days[13]} · {weekly.observed[1]}/7 days observed · {weekly.observed[1] ? formatUsd(weekly.totals[1]) : '—'}</p>
      {#if weekly.observed.some(n => n < 7)}<p class="dim">Partial weeks. Missing days are excluded.</p>{/if}
      {#if weekly.observed.every(Boolean)}
        <p>Prompt tokens per event, including cache · {count(weekly.promptPerEvent[0])} to {count(weekly.promptPerEvent[1])}</p>
        <p>Change <strong>{signed(weekly.totals[1] - weekly.totals[0])}</strong> · volume {signed(weekly.volume)} · effective price {signed(weekly.unit)} · unmatched {signed(weekly.remainder)}</p>
        <p class="dim">Volume uses the prior price per token for each matching account and model. Effective price includes changes in token mix.</p>
      {/if}
    {:else}
      <p class="dim">Select at least 14 days to compare two weeks.</p>
    {/if}
  {/if}
</details>

<style>
  .pricing { font-size: var(--fs-s); font-variant-numeric: tabular-nums; line-height: 1.5; overflow-wrap: anywhere; margin-block-end: var(--sp-4); }
  summary { cursor: pointer; color: var(--accent-text); padding-block: var(--sp-3); }
  .scope, label { display: flex; gap: var(--sp-3); align-items: center; flex-wrap: wrap; min-inline-size: 0; }
  .scope { justify-content: space-between; margin-block: var(--sp-2); }
  select { max-inline-size: 100%; min-inline-size: 0; }
  .dim { color: var(--text-dim); }
  p { margin-block: var(--sp-2); }
  .divider { border-block-start: 1px solid var(--separator); margin-block-start: var(--sp-4); padding-block-start: var(--sp-4); }
  @media (pointer: coarse), (max-width: 640px) {
    summary, select { min-block-size: 44px; }
  }
</style>
