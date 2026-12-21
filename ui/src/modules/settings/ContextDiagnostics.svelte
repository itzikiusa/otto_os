<script lang="ts">
  import { plural } from '../../lib/plural';
  import { loadErrorText } from '../../lib/loadError';
  import SettingsGroup from './SettingsGroup.svelte';
  import {
    DEFAULT_CONTEXT_WINDOW_TOKENS,
    DEFAULT_RESPONSE_HEADROOM_TOKENS,
    type ContextProvider,
  } from '../../lib/contextMemory';
  import {
    contextMemoryApi,
    type ApiAuditContextResp,
    type ApiProviderInstructionOrder,
    type ApiSideBySideOrderPreview,
  } from '../../lib/contextMemoryApi';

  let {
    wsId,
    editing = false,
    previewProvider,
    providers,
    materializeProviders,
    contextWindowTokens = DEFAULT_CONTEXT_WINDOW_TOKENS,
    responseHeadroomTokens = DEFAULT_RESPONSE_HEADROOM_TOKENS,
    refreshSeq = 0,
    compareWithProvider = $bindable(),
    minUserRequestTokens = $bindable(),
  }: {
    wsId: string;
    editing?: boolean;
    previewProvider: ContextProvider;
    providers: readonly ContextProvider[];
    materializeProviders: readonly ContextProvider[];
    contextWindowTokens?: number;
    responseHeadroomTokens?: number;
    refreshSeq?: number;
    compareWithProvider: ContextProvider;
    minUserRequestTokens: number;
  } = $props();

  let audit = $state.raw<ApiAuditContextResp | null>(null);
  let comparison = $state.raw<ApiSideBySideOrderPreview | null>(null);
  let loading = $state(false);
  let diagError = $state('');
  let reqSeq = 0;

  function requestedAuditProviders(): string[] {
    const out: string[] = [];
    for (const p of [...providers, previewProvider, compareWithProvider, 'gemini', 'muse']) {
      if (p && !out.includes(p)) out.push(p);
    }
    return out;
  }

  // OT-07.04, 05, 06, 10, 17: Load viewer-scoped audited breakdown,
  // per-provider reference disclosure, per-provider skip diagnostics, and
  // side-by-side ordered provider comparison directly from the server routes.
  async function refreshDiagnostics(): Promise<void> {
    if (!wsId) {
      audit = null;
      comparison = null;
      diagError = '';
      loading = false;
      return;
    }
    const seq = ++reqSeq;
    loading = true;
    diagError = '';
    const reserve = Math.max(0, Number(minUserRequestTokens) || 0);
    try {
      const [auditRes, compareRes] = await Promise.all([
        contextMemoryApi.auditWorkspaceContext(wsId, {
          provider: previewProvider,
          providers: requestedAuditProviders(),
          context_window_tokens: contextWindowTokens,
          min_user_request_tokens: reserve,
          response_headroom_tokens: responseHeadroomTokens,
        }),
        contextMemoryApi.compareProviders(wsId, {
          left_provider: previewProvider,
          right_provider: compareWithProvider,
        }),
      ]);
      if (seq !== reqSeq) return;
      audit = auditRes;
      comparison = compareRes;
    } catch (e) {
      if (seq === reqSeq) {
        diagError = loadErrorText(e);
      }
    } finally {
      if (seq === reqSeq) loading = false;
    }
  }

  $effect(() => {
    void wsId;
    void previewProvider;
    void compareWithProvider;
    void minUserRequestTokens;
    void contextWindowTokens;
    void responseHeadroomTokens;
    void refreshSeq;
    void providers.length;
    const timer = setTimeout(() => { void refreshDiagnostics(); }, 100);
    return () => clearTimeout(timer);
  });

  const truncatedCount = $derived(
    audit ? audit.token_breakdown.sections.filter((s) => s.truncated).length : 0,
  );
  const remainingForUser = $derived(
    audit
      ? Math.max(
          0,
          contextWindowTokens - responseHeadroomTokens - audit.token_breakdown.total_tokens,
        )
      : 0,
  );
  const anyStaleOrder = $derived(
    comparison
      ? comparison.left.items.some((i) => i.stale) || comparison.right.items.some((i) => i.stale)
      : false,
  );
</script>

{#snippet providerOrderColumn(order: ApiProviderInstructionOrder, testid: string)}
  {@const staleItem = order.items.find((i) => i.stale && i.stale_reason)}
  <div class="diag-order-col" data-testid={testid}>
    <div class="diag-order-head">
      <strong>{order.provider}</strong>
      <span class="diag-badge">v{order.context_version}</span>
      <span class="hint">{order.total_lines} lines · {order.total_tokens} tok</span>
    </div>
    <p class="hint mono">{order.delivery_mode}</p>
    {#if staleItem}
      <p class="diag-stale" data-testid={`${testid}-stale`}>
        Stale vs saved: {staleItem.stale_reason}
      </p>
    {/if}
    {#if order.skipped}
      <p class="hint">Context delivery skipped for this provider.</p>
    {:else if order.items.length === 0}
      <p class="hint">No sections delivered.</p>
    {:else}
      <ol class="diag-order-list">
        {#each order.items as item (`${order.provider}-${item.index}-${item.section_id}`)}
          <li class:omitted={!item.included} data-testid={`${testid}-item`}>
            <span class="diag-item-title">{item.title}</span>
            <span class="diag-badge" class:warn={!item.included}>
              {item.included ? `${item.estimated_tokens} tok` : 'Omitted'}
            </span>
            {#if item.stale}
              <span class="diag-badge warn">Stale</span>
            {/if}
            <div class="hint mono">{item.delivery_channel}</div>
            {#if !item.included && item.stale_reason}
              <div class="hint">{item.stale_reason}</div>
            {/if}
          </li>
        {/each}
      </ol>
    {/if}
  </div>
{/snippet}

<!-- Context diagnostics (OT-07.04, 05, 06, 10, 13, 17) -->
{#if wsId}
  <SettingsGroup title="Context diagnostics" testid="context-diagnostics">
    <div class="diag-controls">
      <div class="field diag-field">
        <label for="cs-reserve-tokens">Reserved for user prompt (tokens)</label>
        <input
          id="cs-reserve-tokens"
          class="input"
          type="number"
          min="0"
          max={contextWindowTokens}
          step="256"
          disabled={!editing}
          bind:value={minUserRequestTokens}
        />
      </div>
      <div class="field diag-field">
        <label for="cs-compare-prov">Compare order with</label>
        <select id="cs-compare-prov" class="input" bind:value={compareWithProvider}>
          {#each materializeProviders as p (p)}
            <option value={p}>{p}</option>
          {/each}
        </select>
      </div>
      <button
        type="button"
        class="btn small"
        disabled={loading}
        onclick={() => void refreshDiagnostics()}
        data-testid="diag-refresh"
      >
        {loading ? 'Auditing…' : 'Refresh audit'}
      </button>
    </div>

    {#if diagError}
      <p class="diag-err" data-testid="diag-error">{diagError}</p>
    {/if}

    {#if audit}
      <p class="hint" data-testid="diag-budget-summary">
        Audited context ({audit.token_breakdown.provider}):
        <strong>{audit.token_breakdown.total_tokens}</strong> / {audit.token_breakdown.budget_tokens} tokens
        ({remainingForUser} tokens remain free for your prompt;
        {truncatedCount} section(s) trimmed under reserve/cap).
      </p>

      {#if audit.token_breakdown.sections.length > 0}
        <details open>
          <summary>Token usage by section ({audit.token_breakdown.sections.length})</summary>
          <table class="diag-table" data-testid="diag-token-table">
            <thead>
              <tr><th>Section</th><th>Tokens</th><th>Share</th><th>Scope</th></tr>
            </thead>
            <tbody>
              {#each audit.token_breakdown.sections as sec (sec.section_id)}
                <tr>
                  <td>
                    {sec.label}
                    {#if sec.truncated}<span class="diag-badge warn">Trimmed</span>{/if}
                  </td>
                  <td>{sec.estimated_tokens}</td>
                  <td>{sec.share_pct.toFixed(1)}%</td>
                  <td>{sec.optional ? 'Optional' : 'Required'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </details>
      {/if}
    {/if}

    {#if comparison}
      <details open={anyStaleOrder || comparison.differences.length > 0} data-testid="diag-side-by-side">
        <summary>
          Side-by-side provider order ({comparison.left.provider} vs {comparison.right.provider} · {plural(comparison.differences.length, 'difference')}{anyStaleOrder ? ' · stale launch detected' : ''})
        </summary>
        <div class="diag-compare-grid">
          {@render providerOrderColumn(comparison.left, 'diag-order-left')}
          {@render providerOrderColumn(comparison.right, 'diag-order-right')}
        </div>
        {#if comparison.differences.length > 0}
          <ul class="diag-list" data-testid="diag-order-diffs">
            {#each comparison.differences as diff (diff.section_id)}
              <li>{diff.detail}</li>
            {/each}
          </ul>
        {:else}
          <p class="hint">Both providers deliver the same ordered sections.</p>
        {/if}
      </details>
    {/if}

    {#if audit && audit.reference_contributions.length > 0}
      <details open={audit.reference_contributions.some((c) => c.reference === 'CONTEXT.md')}>
        <summary>Reference disclosure ({audit.reference_contributions.length})</summary>
        <ul class="diag-list" data-testid="diag-ref-contributions">
          {#each audit.reference_contributions as contrib (`${contrib.reference}-${contrib.mode}`)}
            <li>
              <span class="mono">{contrib.reference}</span>
              <span class="diag-badge" class:warn={contrib.reference === 'CONTEXT.md' && contrib.path_only}>
                {contrib.path_only ? 'Path only' : `${contrib.inlined_bytes} B inlined`}
              </span>
              — {contrib.reason}
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    {#if audit && audit.duplicate_skill_rules.duplicates.length > 0}
      <details open>
        <summary>Duplicate rules across skills ({audit.duplicate_skill_rules.duplicates.length} · ~{audit.duplicate_skill_rules.total_redundant_tokens} redundant tokens)</summary>
        <ul class="diag-list">
          {#each audit.duplicate_skill_rules.duplicates as dup (dup.normalized_rule)}
            <li>
              <strong>{dup.display_rule}</strong>
              ({dup.occurrences.map((o) => `${o.skill_name}:${o.line}`).join(', ')})
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    {#if audit && audit.provider_skips.some((d) => d.skipped_items.length > 0)}
      <details open>
        <summary>Provider delivery notes</summary>
        <ul class="diag-list" data-testid="diag-provider-skips">
          {#each audit.provider_skips.filter((d) => d.skipped_items.length > 0) as diag (diag.provider)}
            <li>
              <strong>{diag.provider}</strong> ({diag.skipped_entirely ? 'skipped' : 'partial'}):
              {diag.skipped_items.map((i) => `${i.label} (${i.reason})`).join('; ')} — {diag.recommendation}
            </li>
          {/each}
        </ul>
      </details>
    {/if}
  </SettingsGroup>
{/if}

<style>
  .field {
    margin: 0;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .diag-err {
    font-size: var(--fs-s);
    color: var(--danger);
    margin: 0;
  }
  .diag-stale {
    font-size: var(--fs-xs);
    color: var(--warning);
    margin: 4px 0;
  }
  summary {
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--accent-text);
  }
  .diag-controls {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
    align-items: flex-end;
  }
  .diag-field {
    min-inline-size: 180px;
    max-inline-size: 240px;
  }
  .diag-table {
    inline-size: 100%;
    border-collapse: collapse;
    margin-block-start: var(--sp-2);
    font-size: var(--fs-s);
  }
  .diag-table th,
  .diag-table td {
    padding-block: 4px;
    padding-inline: 6px;
    border-block-end: 1px solid var(--border);
    text-align: start;
  }
  .diag-table th {
    color: var(--text-dim);
    font-weight: 500;
  }
  .diag-compare-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: var(--sp-3);
    margin-block: var(--sp-2);
  }
  .diag-order-col {
    padding: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    min-inline-size: 0;
  }
  .diag-order-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-1);
    font-size: var(--fs-s);
  }
  .diag-order-list {
    margin-block: var(--sp-2) 0;
    padding-inline-start: 18px;
    font-size: var(--fs-s);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .diag-order-list li.omitted {
    opacity: 0.72;
  }
  .diag-item-title {
    font-weight: 500;
  }
  .diag-list {
    margin-block: var(--sp-2) 0;
    padding-inline-start: 18px;
    font-size: var(--fs-s);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .diag-badge {
    display: inline-block;
    padding-block: 1px;
    padding-inline: 6px;
    margin-inline: 4px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    font-size: var(--fs-xs);
  }
  .diag-badge.warn {
    background: var(--warning-soft);
    color: var(--warning);
  }
</style>
