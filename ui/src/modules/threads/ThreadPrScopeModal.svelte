<script lang="ts">
  // Exact PR & Commit scope preview modal for Threads (OT-13.26).
  // Fetches committed PR diff (`range:<base>...<pinnedHead>`), staged
  // (`target=staged`), and unstaged (`target=worktree`) patches separately so
  // the reviewer sees exact bytes entering the PR vs index vs worktree, exposes
  // unavailable/error/truncated states, flags ambiguous ownership, and keeps
  // unrelated staging intact.
  import { api, isAbortError } from '../../lib/api/client';
  import { gitApi } from '../../lib/api/git';
  import type { DiffResp, Repo, RepoStatusResp } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { git } from '../../lib/stores/git.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import {
    cleanAgentPathsToStage,
    ownershipLabel,
    ownershipTone,
    stageStateLabel,
    stageStateTone,
    type OwnershipAnalysis,
  } from './changesOwnership';
  import {
    buildPrScopePreview,
    formatBytes,
    resolvePrComparisonTarget,
    setPendingPrScopeSelection,
    type PrCommittedFilePreview,
    type PrScopeFilePreview,
    type PrScopeSelection,
  } from './prScopePreview';

  interface Props {
    repo: Repo;
    status: RepoStatusResp;
    analysis: OwnershipAnalysis;
    /** Optional initial PR base branch override. */
    baseBranch?: string | null;
    /** 'pr': opened before creating a PR; 'inspect': opened from Changes tab. */
    intent?: 'pr' | 'inspect';
    onclose: () => void;
    oncommit?: () => void;
    oncreatepr?: (scope: PrScopeSelection) => void;
    onreviewchanges?: () => void;
    onstaged?: () => void;
  }
  let {
    repo,
    status,
    analysis,
    baseBranch = null,
    intent = 'inspect',
    onclose,
    oncommit,
    oncreatepr,
    onreviewchanges,
    onstaged,
  }: Props = $props();

  let stagedDiff = $state.raw<DiffResp | null>(null);
  let worktreeDiff = $state.raw<DiffResp | null>(null);
  let workingDiff = $state.raw<DiffResp | null>(null);
  let committedDiff = $state.raw<DiffResp | null>(null);
  let committedError = $state<string | null>(null);
  let baseOptions = $state.raw<string[]>([]);
  let defaultBase = $state<string | null>(null);
  let selectedBase = $state<string | null>(null);
  let pinnedHead = $state<string | null>(null);
  let refsReady = $state(false);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let retry = $state(0);
  let expandedPath = $state<string | null>(null);
  let expandedCommittedPath = $state<string | null>(null);
  let stagingClean = $state(false);
  const baseSelectId = $props.id();

  const ahead = $derived(status.upstream ? (status.ahead ?? 0) : 0);
  const comparisonTarget = $derived(
    resolvePrComparisonTarget({
      selectedBase: selectedBase ?? baseBranch,
      defaultBase,
      upstream: status.upstream ?? null,
      branch: status.branch || null,
      headSha: pinnedHead,
    }),
  );
  const hasUntracked = $derived(analysis.rows.some((r) => r.untracked));
  const cleanAgentPaths = $derived(cleanAgentPathsToStage(analysis));

  $effect(() => {
    const repoId = repo.id;
    void retry;
    let active = true;
    refsReady = false;
    void gitApi.readRefs(repoId).then((read) => {
      if (!active) return;
      if (read.refs) {
        const current = read.refs.local.find((b) => b.is_current) ?? read.refs.local.find((b) => b.name === status.branch);
        pinnedHead = current?.sha ?? null;
        defaultBase = read.refs.base_branch ?? null;
        const names = new Set<string>();
        if (read.refs.base_branch) names.add(read.refs.base_branch);
        for (const b of read.refs.local) names.add(b.name);
        for (const b of read.refs.remote) names.add(b.name);
        baseOptions = [...names];
        if (!selectedBase) selectedBase = baseBranch ?? read.refs.base_branch ?? null;
      } else {
        defaultBase = null;
        pinnedHead = null;
        baseOptions = [];
      }
      refsReady = true;
    });
    return () => { active = false; };
  });

  $effect(() => {
    if (!refsReady) return;
    const repoId = repo.id;
    const range = comparisonTarget.target;
    const needWorking = hasUntracked;
    void retry;
    const ctl = new AbortController();
    loading = true;
    error = null;
    committedError = null;
    const root = `/repos/${encodeURIComponent(repoId)}/diff`;
    const fetchCommitted = range
      ? api
          .get<DiffResp>(`${root}?target=${encodeURIComponent(range)}`, ctl.signal)
          .then((diff) => ({ diff, err: null as string | null }))
          .catch((e) => {
            if (isAbortError(e)) throw e;
            return { diff: null as DiffResp | null, err: loadErrorText(e) };
          })
      : Promise.resolve({ diff: null as DiffResp | null, err: null as string | null });

    void Promise.all([
      api.get<DiffResp>(`${root}?target=staged`, ctl.signal),
      api.get<DiffResp>(`${root}?target=worktree`, ctl.signal),
      needWorking ? api.get<DiffResp>(`${root}?target=working`, ctl.signal).catch(() => null) : Promise.resolve(null),
      fetchCommitted,
    ])
      .then(([st, wt, wk, cm]) => {
        if (ctl.signal.aborted) return;
        stagedDiff = st;
        worktreeDiff = wt;
        workingDiff = wk;
        committedDiff = cm.diff;
        committedError = cm.err;
      })
      .catch((e) => {
        if (!ctl.signal.aborted && !isAbortError(e)) error = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) loading = false;
      });
    return () => ctl.abort();
  });

  const preview = $derived(
    buildPrScopePreview({
      analysis,
      stagedDiff,
      worktreeDiff,
      workingDiff,
      committedDiff,
      committedError,
      prBase: comparisonTarget.baseRef,
      pinnedHead: comparisonTarget.headRef,
      aheadCommits: ahead,
      upstream: status.upstream ?? null,
      branch: status.branch || null,
    }),
  );

  const canContinueToCreatePr = $derived(
    !loading &&
      preview.committedComparison.state === 'ready' &&
      Boolean(preview.committedComparison.baseRef) &&
      Boolean(pinnedHead || status.branch),
  );

  function continueToCreatePr(): void {
    if (!oncreatepr || !canContinueToCreatePr) return;
    const scope: PrScopeSelection = {
      repoId: repo.id,
      sourceBranch: status.branch || '',
      baseBranch: preview.committedComparison.baseRef!,
      pinnedHead: pinnedHead || preview.committedComparison.headRef,
      comparisonState: preview.committedComparison.state,
      verifiedAt: Date.now(),
    };
    setPendingPrScopeSelection(scope);
    oncreatepr(scope);
  }

  async function stageCleanAgentFiles(): Promise<void> {
    if (cleanAgentPaths.length === 0 || stagingClean) return;
    stagingClean = true;
    try {
      await git.stage(repo.id, cleanAgentPaths, true);
      toasts.info('Staged thread edits', `${plural(cleanAgentPaths.length, 'clean agent file')} staged; unrelated files unchanged.`);
      onstaged?.();
      retry++;
    } catch (e) {
      toastError('Couldn’t stage thread edits', e);
    } finally {
      stagingClean = false;
    }
  }
</script>

{#snippet committedRow(item: PrCommittedFilePreview)}
  {@const isOpen = expandedCommittedPath === item.path}
  <div class="tpsm-file" data-testid="pr-scope-committed-file">
    <div class="tpsm-file-head">
      <button
        type="button"
        class="tpsm-file-toggle"
        dir="ltr"
        aria-expanded={isOpen}
        onclick={() => (expandedCommittedPath = isOpen ? null : item.path)}
      >
        <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        <span class="mono ellipsis">{item.path}</span>
      </button>
      <div class="tpsm-file-badges">
        <Badge tone="ok" variant="outline" label={item.status} />
      </div>
    </div>
    <div class="tpsm-file-metrics mono" dir="ltr">
      {#if item.bytes}
        <span class="tpsm-metric-staged">
          Committed: {formatBytes(item.bytes.changedBytes)} (+{item.bytes.addedLines} −{item.bytes.deletedLines}, {plural(item.bytes.hunkCount, 'hunk')})
        </span>
      {:else if item.isBinary}
        <span class="tpsm-metric-unstaged">Binary file</span>
      {:else}
        <span class="tpsm-metric-unstaged">
          {item.added != null || item.deleted != null ? `+${item.added ?? 0} −${item.deleted ?? 0}` : 'Patch unavailable'}
        </span>
      {/if}
    </div>
    {#if isOpen && item.bytes}
      <div class="tpsm-patches">
        <div class="tpsm-patch-block">
          <p class="tpsm-patch-label">Committed PR patch ({preview.committedComparison.baseRef}…{preview.committedComparison.headRef.slice(0, 8)})</p>
          <pre class="tpsm-pre mono" dir="ltr">{item.bytes.patchPreview}</pre>
        </div>
      </div>
    {/if}
  </div>
{/snippet}

{#snippet fileRow(item: PrScopeFilePreview)}
  {@const isOpen = expandedPath === item.path}
  <div class="tpsm-file" class:ambiguous={item.ambiguousOwnership} data-testid="pr-scope-file">
    <div class="tpsm-file-head">
      <button
        type="button"
        class="tpsm-file-toggle"
        dir="ltr"
        aria-expanded={isOpen}
        onclick={() => (expandedPath = isOpen ? null : item.path)}
      >
        <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />
        <span class="mono ellipsis">{item.path}</span>
      </button>
      <div class="tpsm-file-badges">
        <Badge tone={stageStateTone(item.stageState)} variant="outline" label={stageStateLabel(item.stageState)} />
        <Badge tone={ownershipTone(item.ownershipKind)} label={ownershipLabel(item.ownershipKind, item.owners.length)} />
      </div>
    </div>
    <div class="tpsm-file-metrics mono" dir="ltr">
      {#if item.stagedBytes}
        <span class="tpsm-metric-staged">
          Staged: {formatBytes(item.stagedBytes.changedBytes)} (+{item.stagedBytes.addedLines} −{item.stagedBytes.deletedLines}, {plural(item.stagedBytes.hunkCount, 'hunk')})
        </span>
      {/if}
      {#if item.unstagedBytes}
        <span class="tpsm-metric-unstaged">
          Unstaged: {formatBytes(item.unstagedBytes.changedBytes)} (+{item.unstagedBytes.addedLines} −{item.unstagedBytes.deletedLines}, {plural(item.unstagedBytes.hunkCount, 'hunk')})
        </span>
      {/if}
    </div>
    {#if item.ambiguousReason}
      <p class="tpsm-reason">
        <Icon name="warning" size={12} /> {item.ambiguousReason}
      </p>
    {/if}
    {#if isOpen}
      <div class="tpsm-patches">
        {#if item.stagedBytes}
          <div class="tpsm-patch-block">
            <p class="tpsm-patch-label">Staged bytes (enters next commit)</p>
            <pre class="tpsm-pre mono" dir="ltr">{item.stagedBytes.patchPreview}</pre>
          </div>
        {/if}
        {#if item.unstagedBytes}
          <div class="tpsm-patch-block">
            <p class="tpsm-patch-label">Unstaged bytes (excluded until staged)</p>
            <pre class="tpsm-pre mono" dir="ltr">{item.unstagedBytes.patchPreview}</pre>
          </div>
        {/if}
      </div>
    {/if}
  </div>
{/snippet}

<Modal
  title={intent === 'pr' ? 'Review PR & staging scope' : 'PR & commit scope preview'}
  width={680}
  {onclose}
>
  <div class="tpsm-body" data-testid="thread-pr-scope-modal">
    <p class="tpsm-lead">
      Opening a pull request pushes <strong>committed commits only</strong> on
      <code class="mono" dir="ltr">{preview.branch ?? 'HEAD'}</code>.
      Your staged and unstaged changes stay untouched in the working tree.
    </p>

    <LoadState what="staged and unstaged diffs" variant="panel" {loading} {error} empty={false} onretry={() => retry++}>
      {#if preview.alerts.length > 0}
        <section class="tpsm-section" aria-label="Ownership and staging warnings" data-testid="pr-scope-alerts">
          {#each preview.alerts as alert (alert.id)}
            <div class="tpsm-alert" class:warn={alert.tone === 'warn'}>
              <span class="tpsm-alert-icon" aria-hidden="true">
                <Icon name={alert.tone === 'warn' ? 'warning' : 'info'} size={13} />
              </span>
              <div class="tpsm-alert-copy">
                <p class="tpsm-alert-title">{alert.title}</p>
                <p class="tpsm-alert-detail">{alert.detail}</p>
              </div>
            </div>
          {/each}
        </section>
      {/if}

      <section class="tpsm-section" aria-label="Entering the pull request now" data-testid="pr-scope-committed">
        <div class="tpsm-sec-head">
          <h4>Entering PR now (committed)</h4>
          <div class="tpsm-compare-controls">
            {#if baseOptions.length > 0}
              <label class="tpsm-base-lbl" for={baseSelectId}>Base</label>
              <select
                id={baseSelectId}
                class="input tpsm-base-select"
                data-testid="pr-scope-base-select"
                value={selectedBase ?? preview.committedComparison.baseRef ?? ''}
                onchange={(e) => { selectedBase = (e.currentTarget as HTMLSelectElement).value || null; }}
              >
                {#each baseOptions as opt (opt)}
                  <option value={opt}>{opt}</option>
                {/each}
              </select>
            {/if}
            <Badge
              tone={preview.committedComparison.state === 'error' || preview.committedComparison.state === 'unavailable'
                ? 'warn'
                : preview.committedFiles.length > 0
                  ? 'ok'
                  : 'neutral'}
              label={preview.committedComparison.state === 'error'
                ? 'Comparison failed'
                : preview.committedComparison.state === 'unavailable'
                  ? 'Base unavailable'
                  : preview.committedComparison.state === 'same_branch'
                    ? 'On base branch'
                    : preview.committedFiles.length > 0
                      ? `${plural(preview.committedFiles.length, 'committed file')}`
                      : 'No committed diff'}
            />
          </div>
        </div>
        {#if preview.committedComparison.state === 'error'}
          <p class="tpsm-reason" data-testid="pr-scope-committed-error">
            <Icon name="warning" size={12} /> {preview.committedComparison.error}
          </p>
        {:else if preview.committedComparison.state === 'unavailable'}
          <p class="tpsm-sub" data-testid="pr-scope-committed-unavailable">
            No PR base branch could be resolved. Pick a base branch above to inspect exact committed PR patches.
          </p>
        {:else if preview.committedComparison.state === 'same_branch'}
          <p class="tpsm-sub">
            Current branch matches base <code class="mono" dir="ltr">{preview.committedComparison.baseRef}</code>.
          </p>
        {:else if preview.committedFiles.length > 0}
          <div class="tpsm-sec-head">
            <p class="tpsm-sub">
              Comparing <code class="mono" dir="ltr">{preview.committedComparison.baseRef}…{preview.committedComparison.headRef.slice(0, 8)}</code>
              {preview.aheadCommits > 0 && preview.upstream ? ` (${plural(preview.aheadCommits, 'unpushed commit')} ahead of ${preview.upstream})` : ' (already pushed to tracking branch)'}.
              {#if preview.committedComparison.truncated}<strong> Truncated.</strong>{/if}
            </p>
            <span class="tpsm-tot mono" dir="ltr">{formatBytes(preview.totals.committedBytes)} (+{preview.totals.committedAdded} −{preview.totals.committedDeleted})</span>
          </div>
          <div class="tpsm-list">
            {#each preview.committedFiles as item (item.path)}{@render committedRow(item)}{/each}
          </div>
        {:else}
          <p class="tpsm-sub">
            No committed differences between <code class="mono" dir="ltr">{preview.committedComparison.baseRef}</code> and <code class="mono" dir="ltr">{preview.committedComparison.headRef.slice(0, 8)}</code> — staged and unstaged edits below stay out of the PR until committed.
          </p>
        {/if}
      </section>

      {#if preview.mixedFiles.length > 0}
        <section class="tpsm-section" aria-label="Partially staged files" data-testid="pr-scope-mixed">
          <div class="tpsm-sec-head">
            <h4>Partially staged ({preview.mixedFiles.length})</h4>
            <Badge tone="warn" label="Staged + unstaged in same file" />
          </div>
          <p class="tpsm-sub">Only the staged hunks enter the next commit; unstaged hunks stay in the working tree.</p>
          <div class="tpsm-list">
            {#each preview.mixedFiles as item (item.path)}{@render fileRow(item)}{/each}
          </div>
        </section>
      {/if}

      {#if preview.stagedFiles.length > 0}
        <section class="tpsm-section" aria-label="Staged files" data-testid="pr-scope-staged">
          <div class="tpsm-sec-head">
            <h4>Staged for next commit ({preview.stagedFiles.length})</h4>
            <span class="tpsm-tot mono" dir="ltr">{formatBytes(preview.totals.stagedBytes)} (+{preview.totals.stagedAdded} −{preview.totals.stagedDeleted})</span>
          </div>
          <div class="tpsm-list">
            {#each preview.stagedFiles as item (item.path)}{@render fileRow(item)}{/each}
          </div>
        </section>
      {/if}

      {#if preview.unstagedFiles.length > 0}
        <section class="tpsm-section" aria-label="Excluded unstaged files" data-testid="pr-scope-unstaged">
          <div class="tpsm-sec-head">
            <h4>Excluded from commit & PR ({preview.unstagedFiles.length})</h4>
            <span class="tpsm-tot mono" dir="ltr">{formatBytes(preview.totals.unstagedBytes)} (+{preview.totals.unstagedAdded} −{preview.totals.unstagedDeleted})</span>
          </div>
          <p class="tpsm-sub">Unstaged working-tree edits remain local unless you explicitly stage them.</p>
          <div class="tpsm-list">
            {#each preview.unstagedFiles as item (item.path)}{@render fileRow(item)}{/each}
          </div>
        </section>
      {/if}
    </LoadState>
  </div>

  {#snippet footer()}
    {#if cleanAgentPaths.length > 0}
      <button
        type="button"
        class="btn small ghost tpsm-stage-clean"
        disabled={stagingClean}
        data-testid="pr-scope-stage-clean"
        title="Stage only unstaged files edited cleanly by this thread — skips mixed, multi-agent, and local files"
        onclick={() => void stageCleanAgentFiles()}
      >
        <Icon name="plus" size={12} /> {stagingClean ? 'Staging…' : `Stage ${plural(cleanAgentPaths.length, 'clean thread edit')}`}
      </button>
    {/if}
    {#if onreviewchanges}
      <button type="button" class="btn ghost" onclick={onreviewchanges}>Review in Changes</button>
    {/if}
    {#if oncommit && preview.counts.total > 0}
      <button type="button" class="btn" data-testid="pr-scope-open-commit" onclick={oncommit}>
        <Icon name="commit" size={13} /> Open Commit…
      </button>
    {/if}
    {#if oncreatepr}
      <button
        type="button"
        class="btn primary"
        data-testid="pr-scope-continue"
        disabled={!canContinueToCreatePr}
        title={canContinueToCreatePr
          ? `Continue to Create PR targeting ${preview.committedComparison.baseRef} from ${(pinnedHead ?? preview.committedComparison.headRef).slice(0, 8)}`
          : 'Wait for a valid committed comparison against a base branch before continuing'}
        onclick={continueToCreatePr}
      >
        <Icon name="pr" size={13} /> Continue to Create PR
      </button>
    {:else}
      <button type="button" class="btn" onclick={onclose}>Close</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .tpsm-body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    max-block-size: min(68vh, 560px);
    overflow-y: auto;
    padding-inline-end: var(--sp-1);
  }
  .tpsm-lead {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .tpsm-lead strong {
    font-weight: 600;
  }
  .tpsm-section {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .tpsm-sec-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .tpsm-sec-head h4 {
    margin: 0;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .tpsm-compare-controls {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .tpsm-base-lbl {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tpsm-base-select {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: var(--sp-2);
  }
  .tpsm-sub {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tpsm-tot {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tpsm-alert {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    padding: var(--sp-3);
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--info-soft);
  }
  .tpsm-alert.warn {
    background: var(--warning-soft);
  }
  .tpsm-alert-icon {
    display: inline-flex;
    color: var(--info);
    margin-block-start: var(--sp-1);
    flex-shrink: 0;
  }
  .tpsm-alert.warn .tpsm-alert-icon {
    color: var(--warning);
  }
  .tpsm-alert-copy {
    flex: 1;
    min-inline-size: 0;
  }
  .tpsm-alert-title {
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .tpsm-alert-detail {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tpsm-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .tpsm-file {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .tpsm-file.ambiguous {
    border-color: var(--warning);
  }
  .tpsm-file-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .tpsm-file-toggle {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
  }
  .tpsm-file-badges {
    display: inline-flex;
    flex-wrap: wrap;
    gap: var(--sp-1);
    flex-shrink: 0;
  }
  .tpsm-file-metrics {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-4);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tpsm-metric-staged {
    color: var(--success);
  }
  .tpsm-metric-unstaged {
    color: var(--text-dim);
  }
  .tpsm-reason {
    margin: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .tpsm-patches {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .tpsm-patch-block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .tpsm-patch-label {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 500;
  }
  .tpsm-pre {
    margin: 0;
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--bg);
    border: 1px solid var(--border);
    max-block-size: 180px;
    overflow: auto;
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre;
  }
  .tpsm-stage-clean {
    margin-inline-end: auto;
  }
</style>
