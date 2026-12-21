<script lang="ts">
  // OT-14.07 + OT-14.08 + OT-14.11 + OT-14.27: Compact authoring hygiene bar
  // inside CreatePr (and editable PR descriptions):
  // - User-selected drafting provider (Claude, Codex, Copilot, Local summary)
  // - Manual-edit preservation summary + conflict resolution after agent refresh
  // - Closed-issue reference warnings with 1-click downgrade/remove
  // - Title vs linked-task mismatch warning with 1-click alignment
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { plural } from '../../lib/plural';
  import {
    applyClosedIssueFix,
    applyConflictResolutionToDescription,
    applyTitleTaskAlignment,
    checkTitleTaskConsistency,
    detectClosedIssueReferences,
    DRAFTING_PROVIDERS,
    type DraftingProviderId,
    type KnownIssueRecord,
    type PreserveManualRefreshResult,
  } from './prDraftHygiene';

  interface Props {
    title: string;
    description: string;
    sourceBranch: string;
    headSha?: string | null;
    /** Live current branch head SHA (for detecting drift since scan/draft, OT-14.07/11). */
    liveHeadSha?: string | null;
    selectedProvider: DraftingProviderId;
    onproviderchange: (id: DraftingProviderId) => void;
    ontitlechange: (next: string) => void;
    ondescriptionchange: (next: string) => void;
    knownIssues?: readonly KnownIssueRecord[];
    /** Referenced issue keys whose tracker state could not be loaded (OT-14.07). */
    unavailableIssueKeys?: readonly string[];
    linkedTaskKey?: string | null;
    onlinkedtaskchange?: (next: string) => void;
    lastRefreshMerge?: PreserveManualRefreshResult | null;
    onmergeupdate?: (next: PreserveManualRefreshResult | null) => void;
    disabled?: boolean;
  }
  let {
    title,
    description,
    sourceBranch,
    headSha = null,
    liveHeadSha = null,
    selectedProvider,
    onproviderchange,
    ontitlechange,
    ondescriptionchange,
    knownIssues = [],
    unavailableIssueKeys = [],
    linkedTaskKey = null,
    onlinkedtaskchange,
    lastRefreshMerge = null,
    onmergeupdate,
    disabled = false,
  }: Props = $props();

  const effectiveHeadSha = $derived((headSha ?? '').trim() || (liveHeadSha ?? '').trim() || null);
  const currentLiveHeadSha = $derived((liveHeadSha ?? '').trim() || effectiveHeadSha);

  const closedScan = $derived(detectClosedIssueReferences(description, knownIssues, effectiveHeadSha));
  const titleCheck = $derived(
    checkTitleTaskConsistency({
      title,
      linkedTaskKey,
      sourceBranch,
      description,
      headSha: effectiveHeadSha,
    }),
  );

  async function downgradeClosedRef(idx: number): Promise<void> {
    const finding = closedScan.closedFindings[idx];
    if (!finding) return;
    const res = applyClosedIssueFix({
      description,
      finding,
      mode: finding.isClosingKeyword ? 'downgrade_to_related' : 'remove',
      revisionPin: closedScan.revisionPin,
      liveHeadSha: currentLiveHeadSha,
    });
    if (res.applied) {
      ondescriptionchange(res.description);
      return;
    }
    if (res.verdict.needsReconfirmation) {
      const ok = await confirmer.ask(res.verdict.detail, {
        title: res.verdict.headline,
        confirmLabel: res.verdict.confirmLabel,
        cancelLabel: 'Cancel',
      });
      if (!ok) return;
      const confirmed = applyClosedIssueFix({
        description,
        finding,
        mode: finding.isClosingKeyword ? 'downgrade_to_related' : 'remove',
        revisionPin: closedScan.revisionPin,
        liveHeadSha: closedScan.revisionPin.expectedHeadSha,
      });
      if (confirmed.applied) ondescriptionchange(confirmed.description);
    }
  }

  async function alignTitle(): Promise<void> {
    if (!titleCheck.suggestedTitle) return;
    const res = applyTitleTaskAlignment({
      consistency: titleCheck,
      liveHeadSha: currentLiveHeadSha,
    });
    if (res.applied && res.title) {
      ontitlechange(res.title);
      return;
    }
    // If the branch has no resolved SHA yet (fresh/local) or moved since scan,
    // surface explicit reconfirmation instead of silently dropping the click (OT-14.11).
    if (res.verdict.needsReconfirmation) {
      const ok = await confirmer.ask(res.verdict.detail, {
        title: res.verdict.headline,
        confirmLabel: res.verdict.confirmLabel,
        cancelLabel: 'Cancel',
      });
      if (ok) ontitlechange(titleCheck.suggestedTitle);
    }
  }

  function resolveConflict(key: string, choice: 'keep_manual' | 'take_agent' | 'append_both'): void {
    if (!lastRefreshMerge) return;
    const { description: nextDesc, nextResult } = applyConflictResolutionToDescription({
      currentDescription: description,
      mergeResult: lastRefreshMerge,
      sectionKey: key,
      choice,
    });
    ondescriptionchange(nextDesc);
    onmergeupdate?.(nextResult);
  }
</script>

<div class="dhb" data-testid="pr-draft-hygiene-bar">
  <div class="dhb-provider-row">
    <label class="dhb-prov-label" for="pr-draft-provider">Drafting provider</label>
    <select
      id="pr-draft-provider"
      class="input dhb-select"
      aria-label="Drafting provider"
      value={selectedProvider}
      {disabled}
      onchange={(e) => onproviderchange((e.currentTarget as HTMLSelectElement).value as DraftingProviderId)}
    >
      {#each DRAFTING_PROVIDERS as p (p.id)}
        <option value={p.id} disabled={p.id !== 'claude' && p.id !== 'codex'}>{p.label}</option>
      {/each}
    </select>
    {#if onlinkedtaskchange}
      <label class="dhb-prov-label" for="pr-linked-task">Linked task</label>
      <input
        id="pr-linked-task"
        dir="ltr"
        type="text"
        class="input dhb-task-in mono"
        placeholder="PROJ-124 or #101"
        aria-label="Linked task key"
        value={linkedTaskKey ?? ''}
        {disabled}
        oninput={(e) => onlinkedtaskchange((e.currentTarget as HTMLInputElement).value)}
      />
    {/if}
  </div>

  {#if !titleCheck.consistent && titleCheck.linkedTaskKey}
    <div class="dhb-notice dhb-warn" data-testid="pr-title-task-mismatch">
      <Icon name="warning" size={12} />
      <div class="dhb-notice-body">
        <span class="dhb-notice-title">{titleCheck.headline}</span>
        <span class="dhb-notice-sub">{titleCheck.detail}</span>
      </div>
      {#if titleCheck.suggestedTitle && titleCheck.suggestedTitle !== title}
        <button type="button" class="btn small ghost" {disabled} onclick={() => void alignTitle()}>
          Align to {titleCheck.linkedTaskKey}
        </button>
      {/if}
    </div>
  {/if}

  {#if closedScan.hasClosedReferences}
    <div class="dhb-notice dhb-warn" data-testid="pr-closed-issue-warning">
      <Icon name="warning" size={12} />
      <div class="dhb-notice-body">
        <span class="dhb-notice-title">
          {plural(closedScan.closedFindings.length, 'reference')} to an already-closed issue
        </span>
        {#each closedScan.closedFindings as finding, i (finding.issueKey + ':' + i)}
          <div class="dhb-finding-row">
            <span class="dhb-notice-sub">{finding.detail}</span>
            <button type="button" class="btn small ghost" {disabled} onclick={() => void downgradeClosedRef(i)}>
              {finding.isClosingKeyword ? 'Use “Related to”' : 'Remove'}
            </button>
          </div>
        {/each}
      </div>
    </div>
  {/if}

  {#if unavailableIssueKeys.length > 0}
    <div class="dhb-notice dhb-info" data-testid="pr-issue-lookup-unavailable">
      <Icon name="info" size={12} />
      <div class="dhb-notice-body">
        <span class="dhb-notice-sub">
          Couldn’t verify issue status for {unavailableIssueKeys.join(', ')} (tracker lookup unavailable).
        </span>
      </div>
    </div>
  {/if}

  {#if lastRefreshMerge}
    <div class="dhb-notice dhb-info" data-testid="pr-manual-refresh-merge">
      <Icon name="info" size={12} />
      <div class="dhb-notice-body">
        <span class="dhb-notice-title">
          Manual edits preserved ({plural(lastRefreshMerge.preservedManualKeys.length, 'section')} kept · {plural(lastRefreshMerge.refreshedAgentKeys.length, 'section')} refreshed)
        </span>
        {#each lastRefreshMerge.sections.filter((s) => s.outcome === 'conflict') as sec (sec.key)}
          <div class="dhb-conflict">
            <div class="dhb-conflict-head">
              <span class="mono">{sec.heading || 'Preamble'}</span>
              <Badge tone="warn" label="Edited by both" />
            </div>
            <div class="dhb-conflict-actions">
              <button type="button" class="btn small ghost" {disabled} onclick={() => resolveConflict(sec.key, 'keep_manual')}>Keep mine</button>
              <button type="button" class="btn small ghost" {disabled} onclick={() => resolveConflict(sec.key, 'take_agent')}>Use updated draft</button>
              <button type="button" class="btn small ghost" {disabled} onclick={() => resolveConflict(sec.key, 'append_both')}>Merge both</button>
            </div>
          </div>
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .dhb {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-block-end: 10px;
    font-size: var(--fs-xs);
  }
  .dhb-provider-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .dhb-prov-label {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .dhb-select {
    font-size: var(--fs-xs);
    height: 26px;
    padding-block: 2px;
    padding-inline: 8px;
  }
  .dhb-task-in {
    font-size: var(--fs-xs);
    height: 26px;
    inline-size: 132px;
    padding-block: 2px;
    padding-inline: 8px;
  }
  .dhb-notice {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .dhb-warn {
    border-color: var(--warning);
    color: var(--warning);
  }
  .dhb-info {
    border-color: var(--info);
    color: var(--info);
  }
  .dhb-notice-body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .dhb-notice-title {
    font-weight: 600;
    color: var(--text);
  }
  .dhb-notice-sub {
    color: var(--text-dim);
    line-height: 1.35;
  }
  .dhb-finding-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 6px;
  }
  .dhb-conflict {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-block-start: 4px;
    border-block-start: 1px solid var(--separator);
  }
  .dhb-conflict-head,
  .dhb-conflict-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
