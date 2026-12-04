<script lang="ts">
  // An older goal loop's kept work: "Changes so far", the diff of its retained
  // worktree (GET /goal-loops/{id}/diff), read-only.
  import { api } from '../../lib/api/client';
  import { copyWithToast } from '../../lib/clipboard';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';

  interface GoalLoopDiffResp {
    loop_id: string;
    available: boolean;
    branch: string | null;
    stat: string;
    patch: string;
    truncated: boolean;
    untracked: string[];
  }
  /** The server lists at most this many untracked files. */
  const UNTRACKED_CAP = 500;

  // The page is keyed per loop, so this component is too.
  let { loopId }: { loopId: string } = $props();

  // ---- Worktree diff ("Changes so far") ----
  // Fetched on the first open and kept while the page is open (Refresh re-reads);
  // gone when the page unmounts.
  let diffOpen = $state(false);
  let diffLoading = $state(false);
  let diffError = $state<string | null>(null);
  let diffData = $state.raw<GoalLoopDiffResp | null>(null);
  let diffSeq = 0;

  async function loadDiff(force = false): Promise<void> {
    if (diffData && !force) return;
    const seq = ++diffSeq;
    diffLoading = true;
    diffError = null;
    try {
      const resp = await api.get<GoalLoopDiffResp>(`/goal-loops/${encodeURIComponent(loopId)}/diff`);
      if (seq === diffSeq) diffData = resp;
    } catch (e) {
      if (seq === diffSeq) diffError = loadErrorText(e);
    } finally {
      if (seq === diffSeq) diffLoading = false;
    }
  }

  function toggleDiff(): void {
    diffOpen = !diffOpen;
    if (diffOpen) void loadDiff(false);
  }

  function lineKind(line: string): 'add' | 'del' | 'hunk' | 'head' | 'ctx' {
    if (line.startsWith('diff --git') || line.startsWith('+++ ') || line.startsWith('--- ')) return 'head';
    if (line.startsWith('@@')) return 'hunk';
    if (line.startsWith('+')) return 'add';
    if (line.startsWith('-')) return 'del';
    return 'ctx';
  }
</script>

<section class="ops card-box" aria-label="Changes in the kept work" data-testid="loop-ops-drawer">
      <div class="diff-wrap">
        <div class="diff-bar">
          <button type="button" class="diff-toggle" aria-expanded={diffOpen} onclick={toggleDiff} data-testid="loop-diff-toggle">
            <Icon name={diffOpen ? 'chevronDown' : 'chevronRight'} size={12} />
            <span>Changes so far</span>
            {#if diffData?.branch}<span class="mono dim">({diffData.branch})</span>{/if}
          </button>
          {#if diffOpen}
            <span class="grow"></span>
            {#if diffData?.patch}
              <button
                type="button"
                class="btn small ghost"
                title={diffData.truncated ? 'Only the shown prefix is copied — the full diff was truncated' : 'Copy worktree diff'}
                onclick={() => void copyWithToast(diffData?.patch ?? '', diffData?.truncated ? 'partial worktree diff (truncated)' : 'worktree diff')}
              >
                <Icon name="copy" size={12} /> {diffData.truncated ? 'Copy partial diff' : 'Copy diff'}
              </button>
            {/if}
            <button type="button" class="btn small" disabled={diffLoading} onclick={() => void loadDiff(true)}>
              <Icon name="refresh" size={12} /> {diffLoading ? 'Refreshing…' : 'Refresh'}
            </button>
          {/if}
        </div>
        {#if diffOpen}
          <LoadState
            what="worktree diff"
            variant="compact"
            loading={diffLoading && !diffData}
            error={diffError}
            empty={!diffData}
            rows={4}
            onretry={() => void loadDiff(true)}
          >
            {#snippet emptyView()}
              <p class="dim empty-diff">No worktree changes recorded yet.</p>
            {/snippet}
            {#if diffData && !diffData.available}
              <p class="warn-note" data-testid="loop-diff-unavailable">
                <Icon name="warning" size={12} />
                Worktree unavailable — its retained directory is no longer on disk.
              </p>
            {:else if diffData}
              {#if diffData.stat.trim()}
                <pre class="diff-stat" dir="ltr">{diffData.stat.trim()}</pre>
              {/if}
              {#if diffData.untracked.length > 0}
                <p class="dim small-note">{diffData.untracked.length >= UNTRACKED_CAP ? `The first ${UNTRACKED_CAP} untracked files` : `Untracked files (${diffData.untracked.length})`}</p>
                <ul class="untracked mono" dir="ltr">{#each diffData.untracked as f (f)}<li>{f}</li>{/each}</ul>
              {/if}
              {#if diffData.truncated}
                <p class="warn-note"><Icon name="warning" size={12} /> Diff output was truncated to keep the view responsive.</p>
              {/if}
              {#if diffData.patch.trim()}
                <pre class="diff-patch" dir="ltr" data-testid="loop-diff-patch">{#each diffData.patch.split('\n') as line, i (i)}<span class="dl dl-{lineKind(line)}">{line}
</span>{/each}</pre>
              {:else if diffData.untracked.length === 0}
                <p class="dim empty-diff">Working tree matches its base commit.</p>
              {/if}
            {/if}
          </LoadState>
        {/if}
      </div>
</section>

<style>
  .ops {
    display: flex;
    flex-direction: column;
    gap: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: 12px 14px;
  }
  .dim { color: var(--text-dim); font-size: var(--fs-xs); }
  .diff-wrap {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .diff-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .diff-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
  }
  .grow { flex: 1; }
  .mono { font-family: var(--font-mono); }
  .empty-diff, .small-note { margin: 2px 0; }
  .untracked {
    margin: 0;
    padding-inline-start: 18px;
    max-block-size: 160px;
    overflow-y: auto;
    font-size: var(--fs-xs);
    overflow-wrap: anywhere;
  }
  .warn-note {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .diff-stat {
    margin: 0;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    overflow-x: auto;
  }
  .diff-patch {
    margin: 0;
    padding: 8px;
    max-height: 360px;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .dl { display: block; white-space: pre; }
  .dl-add { color: var(--success); background: var(--success-soft); }
  .dl-del { color: var(--danger); background: var(--danger-soft); }
  .dl-hunk { color: var(--info); }
  .dl-head { font-weight: 600; color: var(--text); }
</style>
