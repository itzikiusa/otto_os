<script lang="ts">
  import SettingsGroup from './SettingsGroup.svelte';
  import { formatEffortLabel } from '../../lib/providerModels';
  import { harnessLabel } from '../../lib/providers';
  import type {
    compareAccountQuotas,
    evaluateWorkspaceAccountPin,
    identifyAffectedJobsForProfileChange,
  } from '../../lib/providerSwitchAccounts';
  import type {
    compareTimeToFirstUsefulResponse,
    ModelModality,
    proposeEffortMapping,
    suggestEquivalentModels,
  } from '../../lib/providerSwitchModels';
  import {
    describeBillingArrangement,
    type diffNativeProfileOverrides,
    type evaluateFallbackBilling,
    type summarizeAdapterExecutables,
  } from '../../lib/providerSwitchProfiles';

  interface Props {
    account: string;
    selectedLabel: string;
    providers: readonly string[];
    providerAccountsForSelected: readonly { id: string; label: string; provider: string }[];
    pinDecision: ReturnType<typeof evaluateWorkspaceAccountPin>;
    approvedAccountIds: readonly string[];
    pinSaving: boolean;
    quotaRows: ReturnType<typeof compareAccountQuotas>;
    selectedExecutable: ReturnType<typeof summarizeAdapterExecutables>['byKey'][string] | undefined;
    overrideReport: ReturnType<typeof diffNativeProfileOverrides> | null;
    selectedModalities: readonly ModelModality[];
    equivalentReport: ReturnType<typeof suggestEquivalentModels>;
    effortNegotiation: ReturnType<typeof proposeEffortMapping>;
    probeEffort: string;
    confirmedEffortChoice: string;
    fallbackProvider: string;
    billingFlag: ReturnType<typeof evaluateFallbackBilling>;
    latencySummary: ReturnType<typeof compareTimeToFirstUsefulResponse>;
    renameDraft: string;
    renameFeedback: string;
    retireImpact: ReturnType<typeof identifyAffectedJobsForProfileChange> | null;
    retireTargetId: string;
    retireFeedback: string;
    ontogglepin: () => void;
    ontogglemodality: (mod: ModelModality) => void;
    onconfirmeffort: (level: string) => void;
    onrename: () => void;
    onretire: () => void;
  }

  let {
    account,
    selectedLabel,
    providers,
    providerAccountsForSelected,
    pinDecision,
    approvedAccountIds,
    pinSaving,
    quotaRows,
    selectedExecutable,
    overrideReport,
    selectedModalities,
    equivalentReport,
    effortNegotiation,
    probeEffort,
    confirmedEffortChoice,
    fallbackProvider = $bindable(),
    billingFlag,
    latencySummary,
    renameDraft = $bindable(),
    renameFeedback,
    retireImpact,
    retireTargetId = $bindable(),
    retireFeedback,
    ontogglepin,
    ontogglemodality,
    onconfirmeffort,
    onrename,
    onretire,
  }: Props = $props();
</script>

<SettingsGroup title="Workspace governance and diagnostics">
  <div class="gov-row" data-testid="workspace-pin-row">
    <div>
      <strong>Workspace account pin</strong>
      <p>{pinDecision.reason}</p>
    </div>
    {#if account}
      <button class="btn small" type="button" disabled={pinSaving} onclick={ontogglepin}>
        {approvedAccountIds.includes(account) ? 'Unpin from workspace' : 'Pin as approved'}
      </button>
    {/if}
  </div>

  {#if quotaRows.length > 0}
    <div class="gov-block" data-testid="account-quotas">
      <strong>Account quotas (last successful readings)</strong>
      {#each quotaRows as row (row.isolationKey)}
        <div class="gov-item">
          <span>{row.label} ({row.provider})</span>
          <span>{row.readingSummary}</span>
        </div>
      {/each}
    </div>
  {/if}

  {#if selectedExecutable}
    <div class="gov-block" data-testid="adapter-executable">
      <strong>Selected CLI executable</strong>
      <p>
        {selectedExecutable.resolvedPath ?? selectedExecutable.requestedProgram}
        · {selectedExecutable.available ? selectedExecutable.resolutionSource : selectedExecutable.error ?? 'missing'}
      </p>
    </div>
  {/if}

  {#if overrideReport}
    <div class="gov-block" data-testid="profile-overrides">
      <strong>Native profile overrides ({overrideReport.overrideCount})</strong>
      {#if overrideReport.entries.length === 0}
        <p>Inherits workspace defaults with no native overrides.</p>
      {:else}
        {#each overrideReport.entries as entry (entry.key)}
          <div class="gov-item">
            <span>{entry.key} = {entry.effectiveValue}</span>
            <span>{entry.explanation}</span>
          </div>
        {/each}
      {/if}
    </div>
  {/if}

  <details class="gov-details">
    <summary>Model equivalents, effort mapping, billing, and profile lifecycle</summary>
    <div class="gov-stack">
      <div class="gov-block" data-testid="equivalent-models">
        <strong>Equivalent models by task modality</strong>
        <div class="chip-row">
          {#each (['vision', 'code', 'reasoning', 'tool_calling'] as const) as mod}
            <button
              type="button"
              class="btn small"
              aria-pressed={selectedModalities.includes(mod)}
              onclick={() => ontogglemodality(mod)}
            >{mod}</button>
          {/each}
        </div>
        <p>
          {equivalentReport.suggestions.length} eligible · {equivalentReport.disqualified.length} excluded
        </p>
        {#if equivalentReport.suggestions.length > 0}
          {#each equivalentReport.suggestions.slice(0, 6) as alt (alt.provider + ':' + (alt.accountId ?? '') + ':' + alt.modelId)}
            <div class="gov-item">
              <span>{alt.displayName}</span>
              <span>{alt.accountId ? `${alt.provider} · ${alt.accountId}` : alt.provider}</span>
            </div>
          {/each}
        {/if}
      </div>

      <div class="gov-block" data-testid="effort-negotiation">
        <strong>Reasoning effort compatibility</strong>
        {#if effortNegotiation.status === 'needs_confirmation'}
          <p>{effortNegotiation.proposal.explanation}</p>
          <div class="chip-row">
            {#each effortNegotiation.proposal.supportedEfforts as level}
              <button type="button" class="btn small" onclick={() => onconfirmeffort(level)}>
                Use {formatEffortLabel(level)}
              </button>
            {/each}
          </div>
          {#if confirmedEffortChoice}
            <p>Confirmed mapping: <strong>{formatEffortLabel(confirmedEffortChoice)}</strong></p>
          {/if}
        {:else if effortNegotiation.status === 'supported_directly'}
          <p>Supported directly: {formatEffortLabel(effortNegotiation.effort)}</p>
        {:else}
          <p>Target has no configurable effort mapping for "{probeEffort}".</p>
        {/if}
      </div>

      <div class="gov-block" data-testid="fallback-billing">
        <strong>Fallback billing arrangement</strong>
        <div class="provider">
          <select class="input" aria-label="Fallback provider" bind:value={fallbackProvider}>
            {#each providers as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
          </select>
          <span>{describeBillingArrangement(billingFlag.toBilling)}</span>
        </div>
        <p class:warn-text={billingFlag.crossesBillingBoundary}>{billingFlag.explanation}</p>
      </div>

      {#if latencySummary.length > 0}
        <div class="gov-block" data-testid="provider-latency">
          <strong>Time to first useful response</strong>
          {#each latencySummary as item (item.isolationKey)}
            <div class="gov-item">
              <span>{item.label}</span>
              <span>{item.available ? (item.medianMs !== undefined ? `${item.medianMs} ms median` : 'No samples yet') : 'Unavailable'}</span>
            </div>
          {/each}
        </div>
      {/if}

      {#if account}
        <div class="gov-block" data-testid="profile-lifecycle">
          <strong>Rename display name (keeps stable alias)</strong>
          <div class="provider">
            <input class="input" type="text" dir="auto" aria-label="Display name" bind:value={renameDraft} placeholder={selectedLabel} />
            <button class="btn small" type="button" onclick={onrename}>Rename</button>
          </div>
          {#if renameFeedback}<p>{renameFeedback}</p>{/if}

          {#if retireImpact}
            <p>
              Retire impact: {retireImpact.affectedJobs.length} job(s) bound to this profile · {retireImpact.unaffectedJobCount} sibling job(s) untouched.
            </p>
            <div class="provider">
              <select class="input" aria-label="Migration target account" bind:value={retireTargetId}>
                <option value="">Select migration target…</option>
                {#each providerAccountsForSelected.filter((a) => a.id !== account) as sibling (sibling.id)}
                  <option value={sibling.id}>{sibling.label}</option>
                {/each}
              </select>
              <button class="btn small" type="button" onclick={onretire}>Migrate & retire</button>
            </div>
            {#if retireFeedback}<p>{retireFeedback}</p>{/if}
          {/if}
        </div>
      {/if}
    </div>
  </details>
</SettingsGroup>

<style>
  .provider { display: flex; gap: var(--sp-5); align-items: center; flex-wrap: wrap; }
  select, input { max-inline-size: 100%; inline-size: auto; }
  @media (pointer: coarse) {
    select, input { min-block-size: var(--hit-min); }
  }
  .gov-row {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: var(--sp-4);
    flex-wrap: wrap;
  }
  .gov-block {
    display: grid;
    gap: var(--sp-2);
    padding-block-start: var(--sp-4);
    border-block-start: 1px solid var(--border);
  }
  .gov-item {
    display: flex;
    justify-content: space-between;
    gap: var(--sp-4);
    flex-wrap: wrap;
  }
  .gov-details {
    padding-block-start: var(--sp-4);
    border-block-start: 1px solid var(--border);
  }
  .gov-details summary {
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .gov-stack { display: grid; gap: var(--sp-4); margin-block-start: var(--sp-4); }
  .chip-row { display: flex; gap: var(--sp-3); flex-wrap: wrap; }
  .warn-text { color: var(--warning); }
  span, p { font-size: var(--fs-s); color: var(--text-dim); margin: 0; }
  strong { font-size: var(--fs-s); color: var(--text); }
</style>
