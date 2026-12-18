<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  // Explicit merge approval. Opened by dropping one local branch onto another in
  // the graph's refs panel — NOTHING merges until the user clicks Merge here.
  // Shows source → target, a strategy picker, a dry-run conflict preview, and a
  // dirty-tree notice: the merge proceeds via stash → merge → pop (auto_stash),
  // it is NOT blocked. A predicted conflict warns and routes into the resolver.
  import type {
    LocalMergeStrategy,
    MergePreview,
    MergeResult,
    RepoStatusResp,
  } from '../../lib/api/types';
  import { api } from '../../lib/api/client';
  import { loadErrorText } from '../../lib/loadError';
  import { git } from '../../lib/stores/git.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  interface Props {
    repoId: string;
    source: string;
    target: string;
    onclose: () => void;
    /** status 'merged' / 'up_to_date' — refresh + close handled by parent. */
    onmerged: (result: MergeResult) => void;
    /** status 'conflicts' — parent should open the conflict resolver. */
    onconflicts: (result: MergeResult) => void;
  }
  let { repoId, source, target, onclose, onmerged, onconflicts }: Props = $props();

  const STRATEGIES: { id: LocalMergeStrategy; label: string; hint: string }[] = [
    { id: 'merge_commit', label: 'Merge commit', hint: 'Always create a merge commit' },
    { id: 'ff', label: 'Fast-forward', hint: 'FF when possible, else a merge commit' },
    { id: 'ff_only', label: 'Fast-forward only', hint: 'Refuse if a merge commit is needed' },
    { id: 'squash', label: 'Squash', hint: 'Collapse source into one commit' },
  ];

  let strategy = $state<LocalMergeStrategy>('merge_commit');
  let merging = $state(false);
  let error = $state<string | null>(null);
  /** A next-step hint under the raw error, when we recognize the failure. */
  let errorHint = $state<string | null>(null);

  // The checkout and stash decision require current status. A conflict
  // prediction is advisory, so it can fail independently.
  let status = $state.raw<RepoStatusResp | null>(null);
  let statusError = $state<string | null>(null);
  let preview = $state.raw<MergePreview | null>(null);
  let previewFailed = $state(false);
  let checking = $state(true);
  let retry = $state(0);

  $effect(() => {
    void retry;
    let live = true;
    void checkMerge(repoId, source, target, () => live);
    return () => { live = false; };
  });

  async function checkMerge(id: string, from: string, to: string, live: () => boolean): Promise<void> {
    checking = true;
    status = preview = null;
    statusError = null;
    previewFailed = false;
    const [tree, prediction] = await Promise.allSettled([
      api.get<RepoStatusResp>(`/repos/${id}/status?fresh=true`, undefined, { noDedupe: true }),
      git.mergePreview(id, from, to),
    ]);
    if (!live()) return;
    if (tree.status === 'rejected') statusError = loadErrorText(tree.reason);
    else if (!tree.value || tree.value.status_error) statusError = tree.value?.status_error || 'No status returned.';
    else status = tree.value;
    if (prediction.status === 'fulfilled') preview = prediction.value;
    else previewFailed = true;
    checking = false;
  }

  /** G-255: a check that could not tell says so — never a silent "Merge" that
   *  reads as "no conflicts". The merge itself stays possible. */
  function uncheckedText(p: MergePreview | null, failed: boolean): string | null {
    if (failed) return 'Couldn’t check for conflicts.';
    return p?.unknown ? `Couldn’t check for conflicts — ${p.unknown}` : null;
  }
  const unchecked = $derived(uncheckedText(preview, previewFailed));

  // LocalGit::working_dirty checks tracked changes before taking a stash.
  const dirty = $derived(status?.changes.some(c => c.kind !== 'untracked' && (c.staged || c.unstaged)));
  const untrackedOnly = $derived(!dirty && !!status?.changes.length && status.changes.every(c => c.kind === 'untracked'));
  const willConflict = $derived(preview?.conflicts === true);
  // A predicted conflict WARNS, it never blocks: the merge is how you get into
  // the conflict resolver (the daemon leaves the merge in progress and returns
  // status:"conflicts", which the parent turns into the resolver view). Blocking
  // here used to make conflicting merges impossible to perform OR resolve in
  // Otto — the modal told you to "resolve on the source branch first", which
  // there was no in-app way to do.
  function canMerge(): boolean {
    return !merging && !checking && status !== null;
  }
  /** G-268: uncommitted work is stashed in both cases — say where it is when
   *  the merge then stops on conflicts (the daemon keeps it parked). */
  function stashNote(changes: number, conflict: boolean, onlyNew = false): string {
    if (onlyNew) return 'Untracked files stay in place. Git may stop if the merge would overwrite them.';
    const then = conflict
      ? 'stashed first, and come back when you resolve and commit the merge, or abort it'
      : 'stashed, the merge applied, then restored';
    return `You have ${plural(changes, 'uncommitted change')}. They’ll be ${then}.`;
  }

  async function doMerge(): Promise<void> {
    if (!canMerge()) return;
    merging = true;
    error = null;
    errorHint = null;
    try {
      // On a dirty tree, stash → merge → pop (kept stashed if it stops on conflicts).
      const result = await git.mergeBranch(repoId, {
        source,
        target,
        strategy,
        auto_stash: dirty,
      });
      if (result.note) toasts.info(result.note);
      if (result.status === 'conflicts') {
        onconflicts(result);
        return;
      }
      // A squash merge reports status 'merged' but commit === null: the changes
      // are STAGED, not committed. Don't imply it's done — tell the user to
      // review & commit from the WIP row.
      if (result.status === 'merged' && result.commit === null) {
        toasts.success('Squash merge staged', 'Review and commit it from the WIP row at the top of the graph');
      } else {
        const verb = result.status === 'up_to_date' ? 'Already up to date' : 'Merged';
        toasts.success(verb, `${source} → ${target}`);
      }
      onmerged(result);
    } catch (e) {
      // Even a failed merge can leave a different branch checked out.
      retry++;
      error = loadErrorText(e);
      // Turn the daemon's message into a next step where we recognize it,
      // instead of leaving the raw git line as a dead end.
      if (/already in progress/i.test(error)) {
        errorHint =
          'Finish or abort the in-progress operation first — open the "Resolve conflicts" tab.';
      } else if (/commit your changes|stash|overwritten/i.test(error)) {
        errorHint = 'Commit or stash your working changes, then retry the merge.';
      } else if (/ff-only|fast-forward/i.test(error)) {
        errorHint = 'A fast-forward isn’t possible — pick another strategy and retry.';
      }
    } finally {
      merging = false;
    }
  }
</script>

<Modal title="Merge branch" width={480} dismissable={!merging} {onclose}>
  <div class="body">
    <!-- source → target -->
    <div class="flow">
      <span class="bchip src" title={source}>
        <Icon name="branch" size={12} />
        <span class="mono">{source}</span>
      </span>
      <span class="arrow"><Icon name="arrowDown" size={14} /></span>
      <span class="bchip tgt" title={target}>
        <Icon name="branch" size={12} />
        <span class="mono">{target}</span>
      </span>
    </div>

    <LoadState variant="compact" what="working tree status" loading={checking}
      error={statusError} empty={!status} onretry={() => retry++}>
      <p class="note">
        {#if status?.branch === target}
          Otto will merge <span class="mono em">{source}</span> into <span class="mono em">{target}</span>.
        {:else}
          Otto will switch to <span class="mono em">{target}</span>, then merge
          <span class="mono em">{source}</span>.
        {/if}
      </p>
    </LoadState>

    <!-- strategy -->
    <div class="section-label">Strategy</div>
    <div class="strats">
      {#each STRATEGIES as s (s.id)}
        <label class="strat" class:active={strategy === s.id}>
          <input type="radio" name="strategy" value={s.id} bind:group={strategy} disabled={merging} />
          <span class="strat-main">
            <span class="strat-label">{s.label}</span>
            <span class="strat-hint dim">{s.hint}</span>
          </span>
        </label>
      {/each}
    </div>

    <!-- pre-merge conflict check -->
    {#if checking}
      <div class="warn check">
        <span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span>
        <span>Checking for conflicts…</span>
      </div>
    {:else if willConflict}
      <div class="block">
        <div class="block-head">
          <Icon name="merge" size={14} />
          <span>
            Merging <span class="mono">{source}</span> into <span class="mono">{target}</span>
            will conflict in {plural(preview?.conflicted_files.length ?? 0, 'file')}. Otto will start the
            merge and open the conflict resolver so you can fix them here — or abort and leave
            <span class="mono">{target}</span> untouched.
          </span>
        </div>
        {#if preview && preview.conflicted_files.length > 0}
          <ul class="conflict-files">
            {#each preview.conflicted_files.slice(0, 12) as f (f)}
              <li class="mono">{f}</li>
            {/each}
            {#if preview.conflicted_files.length > 12}
              <li class="more">+{preview.conflicted_files.length - 12} more</li>
            {/if}
          </ul>
        {/if}
      </div>
    {/if}
    {#if status && (dirty || untrackedOnly)}
      <div class="warn">
        <Icon name="info" size={14} />
        <span>{stashNote(status.changes.length, willConflict, untrackedOnly)}</span>
      </div>
    {/if}

    {#if !checking && unchecked}
      <div class="warn">
        <Icon name="warning" size={14} />
        <span>{unchecked}</span>
      </div>
    {/if}

    {#if error}
      <div class="err" use:announceShown={{ text: error, assertive: true }}>
        <Icon name="warning" size={14} />
        <span>
          {error}
          {#if errorHint}<br /><strong>{errorHint}</strong>{/if}
        </span>
      </div>
    {/if}
  </div>

  {#snippet footer()}
    <button class="btn ghost" onclick={onclose} disabled={merging}>Cancel</button>
    <button class="btn primary" onclick={doMerge} disabled={!canMerge()}>
      {#if merging}
        {dirty ? 'Stashing & merging…' : 'Merging…'}
      {:else if willConflict}
        {dirty ? 'Stash, merge & resolve' : 'Merge & resolve conflicts'}
      {:else if dirty}
        Stash, merge &amp; restore
      {:else}
        Merge
      {/if}
    </button>
  {/snippet}
</Modal>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .flow {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    padding: 6px 0 2px;
  }
  .bchip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    padding: 4px 10px;
    border-radius: var(--radius-s);
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .bchip .mono {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bchip.src {
    background: color-mix(in srgb, var(--success) 14%, transparent);
    color: var(--success);
  }
  .bchip.tgt {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .arrow {
    color: var(--text-dim);
    display: inline-flex;
  }
  .note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: center;
    line-height: 1.5;
  }
  .em {
    color: var(--text);
    font-weight: 600;
  }
  .section-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    color: var(--text-dim);
    text-transform: uppercase;
  }
  .strats {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .strat {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    cursor: pointer;
    transition: border-color var(--dur-fast), background var(--dur-fast);
  }
  .strat:hover {
    background: var(--hover);
  }
  .strat.active {
    border-color: var(--accent);
    background: var(--accent-soft);
  }
  .strat input {
    margin-top: 2px;
    accent-color: var(--accent);
    flex-shrink: 0;
  }
  .strat-main {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }
  .strat-label {
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .strat-hint {
    font-size: var(--fs-xs);
  }
  .warn {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--warning) 14%, transparent);
    color: var(--warning);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .warn.check {
    background: color-mix(in srgb, var(--text-dim) 12%, transparent);
    color: var(--text-dim);
  }
  /* Predicted-conflict notice — a heads-up, NOT a blocker: the merge proceeds
     into the conflict resolver. */
  .block {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--warning) 12%, transparent);
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    color: var(--warning);
    font-size: var(--fs-xs);
    line-height: 1.5;
  }
  .block-head {
    display: flex;
    align-items: flex-start;
    gap: 8px;
  }
  .conflict-files {
    margin: 0;
    padding-inline-start: 22px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    color: var(--text);
  }
  .conflict-files li {
    font-size: var(--fs-xs);
  }
  .conflict-files .more {
    list-style: none;
    margin-inline-start: -14px;
    color: var(--text-dim);
    font-style: italic;
  }
  
  .err {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--danger) 14%, transparent);
    color: var(--danger);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }

  /* ── Mobile + tablet (≤1024px): long branch names / conflict paths break
     instead of overflowing, and the strategy rows get comfortable touch
     targets. The shared Modal already fits the viewport + scrolls when tall. ── */
  @media (max-width: 1024px) {
    /* Keep the source/target chips within the modal — ellipsize, never overflow. */
    .bchip { max-width: 100%; }
    .bchip .mono { min-width: 0; }
    .conflict-files li { overflow-wrap: anywhere; }
    .block-head .mono,
    .note .mono { overflow-wrap: anywhere; }
    .strat { padding: 10px 12px; }
    .strat input { width: 18px; height: 18px; }
    .strat-label { font-size: var(--fs-m); }
    .strat-hint { font-size: var(--fs-xs); }
  }
</style>
