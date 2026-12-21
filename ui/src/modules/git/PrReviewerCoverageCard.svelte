<script lang="ts">
  // OT-14.02: Compact reviewer-coverage card wired into PrSideColumn.
  // Loads repository CODEOWNERS (with optional local override), computes the
  // smallest eligible reviewer set for the actual changed paths, and lists
  // every remaining uncovered file.
  import { api } from '../../lib/api/client';
  import type { DiffResp, PrDetail } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { plural } from '../../lib/plural';
  import {
    computeReviewerCoverage,
    extractCoverageManifest,
    loadCustomCodeowners,
    loadRepoCodeownersDetailed,
    saveCustomCodeowners,
    uncoveredReasonLabel,
  } from './prReviewerCoverage';

  interface Props {
    repoId?: string;
    pr: PrDetail;
    diff?: DiffResp | null;
    changedPaths: readonly string[];
    truncated?: boolean;
    reportedTotalFiles?: number | null;
    /** Authoritative PR target/base commit SHA when known. */
    baseSha?: string | null;
    /** Optional preloaded CODEOWNERS text (skips repo file fetch when supplied). */
    codeownersText?: string | null;
    /** Optional callback when the user picks a suggested reviewer handle. */
    onselectreviewer?: (handle: string) => void;
  }
  let { repoId, pr, diff = null, changedPaths, truncated = false, reportedTotalFiles = null, baseSha = null, codeownersText = null, onselectreviewer }: Props = $props();

  let fetchedText = $state<string | null>(null);
  let sourcePath = $state<string | null>(null);
  let sourceRev = $state<string | null>(null);
  let unavailableReason = $state<string | null>(null);
  let loadedFor = '';
  let unmounted = false;
  let editingRules = $state(false);
  let customText = $state('');

  $effect(() => () => {
    unmounted = true;
  });

  // Derive primitive fetch inputs so quiet PR refreshes that replace `pr` with a
  // new object for the SAME target branch/revision do NOT cancel the in-flight
  // CODEOWNERS fetch.
  const targetBranchKey = $derived(pr.target_branch || '');
  const baseShaKey = $derived(baseSha || '');
  const headShaKey = $derived(pr.head_sha || '');
  const fetchKey = $derived(
    repoId ? `${repoId}@${baseShaKey || targetBranchKey || headShaKey || 'HEAD'}` : '',
  );

  $effect(() => {
    const rid = repoId;
    const key = fetchKey;
    if (codeownersText !== null) {
      fetchedText = codeownersText;
      sourcePath = 'CODEOWNERS';
      unavailableReason = null;
      return;
    }
    if (!rid || !key) return;
    customText = loadCustomCodeowners(rid);
    if (loadedFor === key) return;
    loadedFor = key;
    const targetBranch = targetBranchKey;
    const bSha = baseShaKey;
    const hSha = headShaKey;
    void loadRepoCodeownersDetailed(
      <T = unknown>(url: string) => api.get<T>(url),
      rid,
      {
        targetBranch: targetBranch || null,
        baseSha: bSha || null,
        headSha: hSha || null,
      },
    ).then((outcome) => {
      if (unmounted || loadedFor !== key) return;
      if (outcome.status === 'found') {
        fetchedText = outcome.content;
        sourcePath = outcome.path;
        sourceRev = outcome.rev;
        unavailableReason = null;
      } else if (outcome.status === 'rev_unavailable') {
        fetchedText = '';
        sourcePath = null;
        sourceRev = outcome.requestedRev;
        unavailableReason = outcome.reason;
      } else {
        fetchedText = '';
        sourcePath = null;
        sourceRev = outcome.rev;
        unavailableReason = null;
      }
    });
  });

  const activeRulesText = $derived(
    customText.trim() !== '' ? customText : (codeownersText ?? fetchedText ?? ''),
  );
  const hasRules = $derived(activeRulesText.trim() !== '');

  const approvedReviewers = $derived.by(() => {
    const out = new Set<string>();
    for (const r of pr.reviewers ?? []) if (r.approved) out.add(r.name);
    for (const n of pr.approved_by ?? []) out.add(n);
    return [...out];
  });
  const requestedReviewers = $derived((pr.reviewers ?? []).map((r) => r.name));

  const manifest = $derived(
    extractCoverageManifest(diff, pr as unknown as Record<string, unknown>, changedPaths),
  );
  const effPaths = $derived(manifest.changedPaths);
  const effTruncated = $derived(Boolean(truncated || manifest.truncated));
  const effReportedTotal = $derived(reportedTotalFiles ?? manifest.reportedTotalFiles);

  const coverage = $derived(
    effPaths.length > 0 && hasRules
      ? computeReviewerCoverage({
          codeownersText: activeRulesText,
          changedPaths: effPaths,
          author: pr.author,
          approvedReviewers,
          requestedReviewers,
          truncated: effTruncated,
          reportedTotalFiles: effReportedTotal,
        })
      : null,
  );

  let showAreas = $state(false);
  let showUncovered = $state(true);

  function saveRules(): void {
    if (repoId) saveCustomCodeowners(repoId, customText);
    editingRules = false;
  }

  function copyAllSuggested(): void {
    if (!coverage || coverage.minimalReviewerSet.length === 0) return;
    const handles = coverage.minimalReviewerSet.map((r) => r.handle).join(' ');
    void copyWithToast(handles, 'Suggested reviewers');
  }
</script>

{#if effPaths.length > 0 || hasRules || editingRules}
  <section class="rc" aria-label="Reviewer coverage" data-testid="pr-reviewer-coverage" data-partial={coverage?.partial ? 'true' : undefined}>
    <h3 class="rc-h">
      <span>
        Reviewer coverage
        {#if coverage}
          <span class="rc-meta">
            {#if coverage.partial}
              · partial{#if coverage.unassessedCount !== null} ({coverage.unassessedCount} omitted){/if}
            {:else if coverage.minimalReviewerSet.length > 0}
              · {plural(coverage.minimalReviewerSet.length, 'suggested')}
            {:else if coverage.coveredFiles.length > 0}
              · covered
            {/if}
            {#if coverage.uncoveredFiles.length > 0}
              · {coverage.uncoveredFiles.length} uncovered
            {/if}
          </span>
        {/if}
      </span>
      <span class="rc-h-actions">
        {#if coverage && coverage.minimalReviewerSet.length > 0}
          <button
            type="button"
            class="rc-icon-btn"
            aria-label="Copy smallest reviewer set"
            title="Copy smallest reviewer set"
            onclick={copyAllSuggested}
          ><Icon name="copy" size={12} /></button>
        {/if}
        <button
          type="button"
          class="rc-icon-btn"
          aria-label="Edit CODEOWNERS rules"
          title={sourcePath ? `Rules from ${sourcePath} — click to override` : 'Provide CODEOWNERS rules'}
          onclick={() => (editingRules = !editingRules)}
        ><Icon name="sliders" size={12} /></button>
      </span>
    </h3>

    {#if editingRules}
      <div class="rc-editor">
        <textarea
          dir="ltr"
          class="input rc-textarea mono"
          rows="4"
          aria-label="CODEOWNERS ownership rules"
          placeholder="/api/ @alice @bob&#10;/ui/ @bob @carol"
          bind:value={customText}
        ></textarea>
        <div class="rc-editor-foot">
          <button type="button" class="btn small ghost" onclick={() => (editingRules = false)}>Cancel</button>
          <button type="button" class="btn small primary" onclick={saveRules}>Apply rules</button>
        </div>
      </div>
    {:else if !hasRules}
      {#if unavailableReason}
        <p class="dim rc-empty" data-testid="pr-coverage-rev-unavailable">{unavailableReason}</p>
      {:else}
        <p class="dim rc-empty">No CODEOWNERS file found{sourceRev ? ` at ${sourceRev}` : ''} for this repository.</p>
      {/if}
    {:else if effPaths.length === 0}
      <p class="dim rc-empty">Open Files to evaluate ownership coverage for changed paths.</p>
    {:else if coverage}
      {#if coverage.partial && coverage.completenessNotice}
        <div class="rc-partial" role="note" data-testid="pr-coverage-partial">
          <Icon name="warning" size={12} />
          <span>{coverage.completenessNotice}</span>
        </div>
      {/if}
      {#if coverage.minimalReviewerSet.length > 0}
        <div class="rc-block">
          <div class="rc-sub">{coverage.partial ? 'Smallest eligible set (listed files only)' : 'Smallest eligible set'}</div>
          <div class="rc-picks" data-testid="pr-minimal-reviewers">
            {#each coverage.minimalReviewerSet as reviewer (reviewer.handle)}
              <button
                type="button"
                class="rc-pick"
                title="Covers {plural(reviewer.coveredPaths.length, 'file')} ({reviewer.coveredAreas.join(', ')}) — click to copy"
                onclick={() => {
                  onselectreviewer?.(reviewer.handle);
                  void copyWithToast(reviewer.handle, 'Reviewer handle');
                }}
              >
                <Icon name="userCheck" size={12} />
                <span class="mono">{reviewer.handle}</span>
                <span class="dim">{plural(reviewer.coveredPaths.length, 'file')}</span>
              </button>
            {/each}
          </div>
        </div>
      {:else if coverage.coveredFiles.length > 0}
        {#if coverage.partial}
          <div class="rc-partial-ok" data-testid="pr-coverage-partial-satisfied">
            <Icon name="warning" size={12} />
            <span>Listed owned files ({coverage.coveredFiles.length}) satisfied — {coverage.unassessedCount !== null ? `${plural(coverage.unassessedCount, 'omitted file')} unassessed` : 'omitted files unassessed'}</span>
          </div>
        {:else}
          <div class="rc-ok" data-testid="pr-coverage-satisfied">
            <Icon name="check" size={12} />
            <span>All {plural(coverage.coveredFiles.length, 'owned file')} satisfied by current approvals</span>
          </div>
        {/if}
      {/if}

      {#if coverage.alreadyApprovedOwners.length > 0}
        <div class="rc-block">
          <div class="rc-sub">Approved coverage</div>
          <div class="rc-approved">
            {#each coverage.alreadyApprovedOwners as ap (ap.handle)}
              <Badge
                tone="ok"
                label="{ap.handle} ({ap.coveredPaths.length})"
                title="Approved {plural(ap.coveredPaths.length, 'file')}"
              />
            {/each}
          </div>
        </div>
      {/if}

      {#if coverage.areas.length > 0}
        <div class="rc-block">
          <button
            type="button"
            class="rc-toggle"
            aria-expanded={showAreas}
            onclick={() => (showAreas = !showAreas)}
          >
            <Icon name={showAreas ? 'chevronDown' : 'chevronRight'} size={12} />
            <span>{plural(coverage.areas.length, 'owned area')} touched</span>
          </button>
          {#if showAreas}
            <ul class="rc-areas">
              {#each coverage.areas as area (area.line + ':' + area.pattern)}
                <li class="rc-area-row">
                  <span class="mono rc-pat" dir="ltr" title={area.pattern}>{area.pattern}</span>
                  <span class="dim">{plural(area.paths.length, 'file')}</span>
                  <Badge
                    tone={area.satisfied ? 'ok' : 'neutral'}
                    label={area.satisfied ? 'Approved' : area.eligibleOwners.join(', ')}
                  />
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}

      {#if coverage.uncoveredFiles.length > 0}
        <div class="rc-block" data-testid="pr-uncovered-files">
          <button
            type="button"
            class="rc-toggle rc-warn-toggle"
            aria-expanded={showUncovered}
            onclick={() => (showUncovered = !showUncovered)}
          >
            <Icon name="warning" size={12} />
            <span>{plural(coverage.uncoveredFiles.length, 'uncovered file')}</span>
          </button>
          {#if showUncovered}
            <ul class="rc-uncovered">
              {#each coverage.uncoveredFiles.slice(0, 8) as u (u.path)}
                <li class="rc-uncovered-row">
                  <span class="mono rc-path" dir="ltr" title={u.path}>{u.path}</span>
                  <Badge tone="warn" label={uncoveredReasonLabel(u.reason)} />
                </li>
              {/each}
              {#if coverage.uncoveredFiles.length > 8}
                <li class="dim rc-more">+{coverage.uncoveredFiles.length - 8} more uncovered files</li>
              {/if}
            </ul>
          {/if}
        </div>
      {/if}
    {/if}
  </section>
{/if}

<style>
  .rc {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .rc-h {
    margin: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .rc-meta {
    text-transform: none;
    letter-spacing: 0;
    font-weight: 400;
  }
  .rc-h-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .rc-icon-btn {
    background: none;
    border: none;
    padding: 4px;
    margin: -4px 0;
    color: var(--text-dim);
    cursor: pointer;
    display: inline-flex;
    border-radius: var(--radius-s);
  }
  .rc-icon-btn:hover,
  .rc-icon-btn:focus-visible {
    color: var(--text);
  }
  .rc-empty {
    margin: 0;
    font-size: var(--fs-xs);
  }
  .rc-block {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .rc-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rc-picks {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .rc-pick {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 4px 8px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    cursor: pointer;
    max-width: 100%;
  }
  .rc-pick:hover,
  .rc-pick:focus-visible {
    border-color: var(--accent-line-strong);
    background: var(--accent-faint);
  }
  .rc-ok {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--success);
    font-size: var(--fs-xs);
  }
  .rc-partial,
  .rc-partial-ok {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
    line-height: 1.35;
  }
  .rc-approved {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .rc-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    padding: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    text-align: start;
  }
  .rc-toggle:hover,
  .rc-toggle:focus-visible {
    color: var(--text);
  }
  .rc-warn-toggle {
    color: var(--warning);
  }
  .rc-areas,
  .rc-uncovered {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .rc-area-row,
  .rc-uncovered-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    font-size: var(--fs-xs);
    padding: 4px 6px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    min-width: 0;
  }
  .rc-pat,
  .rc-path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1 1 110px;
  }
  .rc-more {
    font-size: var(--fs-xs);
  }
  .rc-editor {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .rc-textarea {
    width: 100%;
    font-size: var(--fs-xs);
  }
  .rc-editor-foot {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>