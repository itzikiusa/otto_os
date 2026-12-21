<script lang="ts">
  // OT-14.20 + OT-14.19 + OT-14.10: Merge-strategy commit-history preview,
  // synthetic merge CI explanation, and provider permission checklist inside
  // PrMergeModal.
  import type { MergeStrategy, PrMergeCheck } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import {
    describeMergeStrategyEffects,
    evaluateSubmissionPermissions,
    explainSyntheticMergeCi,
  } from './prForgeGovernance';

  interface Props {
    provider: string | null | undefined;
    prNumber: number;
    sourceBranch: string;
    targetBranch: string;
    headSha: string | null;
    targetBaseSha?: string | null;
    commitCount: number | null;
    selectedStrategy: MergeStrategy;
    allowedStrategies?: readonly MergeStrategy[] | null;
    behindTarget?: boolean;
    testedSha?: string | null;
    testedMergeCommitSha?: string | null;
    liveMergeCommitSha?: string | null;
    ciRefName?: string | null;
    mergeChecks?: readonly PrMergeCheck[] | null;
    lastErrorStatus?: number | null;
    lastErrorMessage?: string | null;
    tokenScopes?: readonly string[];
  }
  let {
    provider,
    prNumber,
    sourceBranch,
    targetBranch,
    headSha,
    targetBaseSha = null,
    commitCount,
    selectedStrategy,
    allowedStrategies,
    behindTarget = false,
    testedSha = null,
    testedMergeCommitSha = null,
    liveMergeCommitSha = null,
    ciRefName = null,
    mergeChecks = null,
    lastErrorStatus = null,
    lastErrorMessage = null,
    tokenScopes,
  }: Props = $props();

  let showAllStrategies = $state(false);
  let showPermissions = $state(false);

  const matrix = $derived(
    describeMergeStrategyEffects({
      provider,
      sourceBranch,
      targetBranch,
      headSha,
      commitCount,
      allowedStrategies,
      behindTarget,
    }),
  );

  const activeEffect = $derived(
    matrix.effects.find((e) => e.strategy === selectedStrategy) ?? matrix.effects[0],
  );

  const syntheticCi = $derived(
    explainSyntheticMergeCi({
      provider,
      prNumber,
      prHeadSha: headSha,
      targetBranch,
      targetBaseSha,
      testedSha,
      testedMergeCommitSha,
      liveMergeCommitSha,
      ciRefName,
    }),
  );

  const permissions = $derived(
    evaluateSubmissionPermissions({
      provider,
      headSha,
      tokenScopes,
      lastErrorStatus,
      lastErrorMessage,
      mergeChecks,
    }),
  );
</script>

<div class="msp" data-testid="pr-merge-strategy-preview">
  {#if activeEffect}
    <div class="msp-card">
      <div class="msp-head">
        <span class="msp-title">History effect · {activeEffect.label}</span>
        <span class="msp-badges">
          <Badge tone={activeEffect.linearHistory ? 'info' : 'neutral'} label={activeEffect.linearHistory ? 'Linear' : 'Merge graph'} />
          <Badge tone={activeEffect.preservesCommitShas ? 'ok' : 'warn'} label={activeEffect.preservesCommitShas ? 'SHAs kept' : 'New SHAs'} />
        </span>
      </div>
      <p class="msp-summary">{activeEffect.summary}</p>
      <pre class="msp-graph mono" dir="ltr">{activeEffect.historyPreview.join('\n')}</pre>
      {#each activeEffect.warnings as w (w)}
        <p class="msp-warn"><Icon name="warning" size={12} /><span>{w}</span></p>
      {/each}
      <button
        type="button"
        class="msp-toggle"
        aria-expanded={showAllStrategies}
        onclick={() => (showAllStrategies = !showAllStrategies)}
      >
        <Icon name={showAllStrategies ? 'chevronDown' : 'chevronRight'} size={12} />
        <span>Compare all merge strategies</span>
      </button>
      {#if showAllStrategies}
        <div class="msp-compare" data-testid="pr-strategy-comparison">
          {#each matrix.effects as eff (eff.strategy)}
            <div class="msp-cmp-row" class:selected={eff.strategy === selectedStrategy} class:disallowed={eff.availability === 'disallowed'}>
              <div class="msp-cmp-top">
                <span class="msp-cmp-name">{eff.label}</span>
                {#if eff.availability === 'disallowed'}
                  <Badge tone="bad" label="Not allowed" />
                {:else}
                  <span class="msp-badges">
                    {#if eff.availability === 'unknown'}
                      <Badge tone="neutral" label="Policy unknown" />
                    {/if}
                    <Badge
                      tone="neutral"
                      label={eff.resultingCommitsOnTarget !== null ? `+${eff.resultingCommitsOnTarget} on ${targetBranch}` : `Commits unknown`}
                    />
                  </span>
                {/if}
              </div>
              <p class="msp-cmp-desc">{eff.availability === 'disallowed' ? eff.disallowedReason : eff.summary}</p>
            </div>
          {/each}
        </div>
      {/if}
    </div>
  {/if}

  {#if syntheticCi.isSyntheticMerge}
    <div class="msp-card" class:msp-stale={syntheticCi.isStale} data-testid="pr-synthetic-merge-ci">
      <div class="msp-head">
        <span class="msp-title">
          <Icon name={syntheticCi.isStale ? 'warning' : 'info'} size={12} />
          {syntheticCi.headline}
        </span>
        <Badge tone={syntheticCi.isStale ? 'warn' : 'info'} label={syntheticCi.isStale ? 'Stale merge ref' : 'Synthetic merge'} />
      </div>
      <p class="msp-summary">{syntheticCi.explanation}</p>
      {#if syntheticCi.reproduceCommand}
        <div class="msp-cmd-row">
          <code class="msp-cmd mono" dir="ltr">{syntheticCi.reproduceCommand}</code>
          <button
            type="button"
            class="btn small ghost"
            onclick={() => syntheticCi.reproduceCommand && void copyWithToast(syntheticCi.reproduceCommand, 'Synthetic merge checkout command')}
          ><Icon name="copy" size={12} /> Copy</button>
        </div>
      {/if}
    </div>
  {/if}

  {#if permissions.missingCount > 0 || showPermissions}
    <div class="msp-card" data-testid="pr-permission-checklist" data-perm-status={permissions.overallStatus}>
      <div class="msp-head">
        <span class="msp-title">
          <Icon name="shield" size={12} />
          Submission permissions ({permissions.provider})
        </span>
        <Badge
          tone={permissions.overallStatus === 'missing' || permissions.overallStatus === 'workspace_denied'
            ? 'bad'
            : permissions.overallStatus === 'verified'
              ? 'ok'
              : 'neutral'}
          label={permissions.overallStatus === 'workspace_denied'
            ? 'Workspace role required'
            : permissions.overallStatus === 'missing'
              ? `${permissions.missingCount} missing`
              : permissions.overallStatus === 'verified'
                ? 'Verified'
                : 'Unverified'}
        />
      </div>
      <p class="msp-summary">{permissions.summary}</p>
      <ul class="msp-perms">
        {#each permissions.items as item (item.id)}
          <li class="msp-perm-row">
            <span class="msp-perm-ic" data-status={item.status} aria-hidden="true">
              <Icon name={item.status === 'present' ? 'check' : item.status === 'missing' ? 'x' : 'info'} size={12} />
            </span>
            <div class="msp-perm-body">
              <span class="msp-perm-label">{item.label}</span>
              <span class="msp-perm-sub">
                {item.status === 'missing'
                  ? item.remediation
                  : item.status === 'unverified'
                    ? `Not verified from token scopes — ${item.requiredFor}`
                    : item.requiredFor}
              </span>
            </div>
          </li>
        {/each}
      </ul>
    </div>
  {:else}
    <button
      type="button"
      class="msp-toggle"
      aria-expanded={showPermissions}
      onclick={() => (showPermissions = !showPermissions)}
    >
      <Icon name="shield" size={12} />
      <span>View {permissions.provider} submission permission checklist</span>
    </button>
  {/if}
</div>

<style>
  .msp {
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .msp-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .msp-stale {
    border-color: var(--warning);
  }
  .msp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 6px;
  }
  .msp-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
    color: var(--text);
  }
  .msp-badges {
    display: inline-flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .msp-summary,
  .msp-cmp-desc {
    margin: 0;
    color: var(--text-dim);
    line-height: 1.4;
  }
  .msp-graph {
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--separator);
    font-size: var(--fs-xs);
    line-height: 1.4;
    overflow-x: auto;
    color: var(--text);
  }
  .msp-warn {
    margin: 0;
    display: flex;
    align-items: flex-start;
    gap: 6px;
    color: var(--warning);
    line-height: 1.4;
  }
  .msp-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    align-self: flex-start;
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    cursor: pointer;
    text-align: start;
  }
  .msp-toggle:hover,
  .msp-toggle:focus-visible {
    text-decoration: underline;
  }
  .msp-compare {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block-start: 4px;
    border-block-start: 1px solid var(--separator);
  }
  .msp-cmp-row {
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .msp-cmp-row.selected {
    border-color: var(--accent-line-strong);
    background: var(--accent-faint);
  }
  .msp-cmp-row.disallowed {
    opacity: var(--disabled-opacity);
  }
  .msp-cmp-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .msp-cmp-name {
    font-weight: 600;
    color: var(--text);
  }
  .msp-cmd-row {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .msp-cmd {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--separator);
    color: var(--text);
  }
  .msp-perms {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .msp-perm-row {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .msp-perm-ic {
    display: inline-flex;
    flex: none;
    padding-block-start: 2px;
    color: var(--text-dim);
  }
  .msp-perm-ic[data-status='present'] { color: var(--success); }
  .msp-perm-ic[data-status='missing'] { color: var(--danger); }
  .msp-perm-body {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .msp-perm-label {
    color: var(--text);
    font-weight: 500;
  }
  .msp-perm-sub {
    color: var(--text-dim);
    line-height: 1.35;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
