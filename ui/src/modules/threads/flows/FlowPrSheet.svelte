<script lang="ts">
  // Flow Monitor › Summary › Create pull request: what the PR would hold —
  // destination, branch, files, commits that ride along — with an editable
  // title and description, before anything is sent. Files that mixed the
  // person's uncommitted edits with the run's refuse the PR; a repository
  // Otto does not know gets a plain line and the changed files.
  import type { FlowPullRequest, FlowPullRequestPreview, FlowPullRequestReq, ThreadFlowTask } from '../../../lib/api/types';
  import { createFlowPullRequest, previewFlowPullRequest } from '../../../lib/api/thread-flows';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { toastError } from '../../../lib/toastError';

  interface Props {
    runId: string;
    /** The repository's folder on a run over several repositories. */
    repo?: string;
    /** Tasks in this flow run (enables coherent subset pull request selection). */
    tasks?: ThreadFlowTask[];
    onclose: () => void;
    oncreated: (pr: FlowPullRequest) => void;
  }
  let { runId, repo, tasks = [], onclose, oncreated }: Props = $props();
  const completedTasks = $derived(tasks.filter((t) => t.status === 'done'));
  let selectedTaskIds = $state<string[]>([]);
  let subsetMode = $state(false);
  let recheckCommand = $state('');

  const activeTaskIds = $derived(subsetMode ? selectedTaskIds : undefined);
  const scope = $derived<FlowPullRequestReq>({
    ...(repo ? { repo } : {}),
    ...(activeTaskIds ? { task_ids: activeTaskIds } : {}),
    ...(subsetMode && recheckCommand.trim() ? { recheck_command: recheckCommand.trim() } : {}),
  });

  let preview = $state.raw<FlowPullRequestPreview | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  let title = $state('');
  let description = $state('');
  let draft = $state(false);
  let busy = $state(false);
  let userEditedText = false;

  function toggleSubsetMode(enabled: boolean): void {
    subsetMode = enabled;
    if (enabled && selectedTaskIds.length === 0) {
      selectedTaskIds = completedTasks.map((t) => t.id);
    }
  }

  function toggleTask(taskId: string): void {
    if (!subsetMode) {
      subsetMode = true;
      selectedTaskIds = completedTasks.map((t) => t.id).filter((id) => id !== taskId);
      return;
    }
    if (selectedTaskIds.includes(taskId)) {
      selectedTaskIds = selectedTaskIds.filter((id) => id !== taskId);
    } else {
      selectedTaskIds = [...selectedTaskIds, taskId];
    }
  }

  $effect(() => {
    void retry;
    const req = scope;
    let alive = true;
    error = null;
    previewFlowPullRequest(runId, req)
      .then((p) => {
        if (!alive) return;
        preview = p;
        if (!userEditedText) {
          title = p.title;
          description = p.description;
        }
      })
      .catch((e) => {
        if (alive) error = loadErrorText(e);
      });
    return () => {
      alive = false;
    };
  });

  const blocked = $derived(preview?.blocked_files ?? []);
  const missingDeps = $derived(preview?.missing_dependencies ?? []);
  const subsetError = $derived(preview?.subset_error ?? null);
  const staleClaims = $derived(preview?.stale_claims ?? []);
  const derivedRechecks = $derived(preview?.derived_recheck_commands ?? []);
  const isChangedSubset = $derived(subsetMode && (preview?.excluded_task_ids?.length ?? 0) > 0);
  const needsRecheckCmd = $derived(isChangedSubset && derivedRechecks.length === 0 && !recheckCommand.trim());
  const registered = $derived(!!preview?.repo_id);
  const canCreate = $derived(
    !!preview &&
      registered &&
      blocked.length === 0 &&
      missingDeps.length === 0 &&
      !subsetError &&
      staleClaims.length === 0 &&
      !needsRecheckCmd &&
      !preview.target_missing &&
      preview.files.length > 0 &&
      title.trim() !== '' &&
      !busy,
  );
  const dirty = $derived(!!preview && (title !== preview.title || description !== preview.description));

  async function create(): Promise<void> {
    if (!canCreate) return;
    busy = true;
    try {
      const req: FlowPullRequestReq = {
        ...scope,
        title: title.trim(),
        description,
        draft,
        head: preview?.head,
      };
      oncreated(await createFlowPullRequest(runId, req));
    } catch (e) {
      toastError('Couldn’t open the pull request', e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={repo ? `Create pull request · ${repo}` : 'Create pull request'} width={560} onclose={onclose} dismissable={!busy} {dirty}>
  <div class="fpr" data-testid="flow-pr-sheet">
    <LoadState what="the pull request preview" loading={!preview && !error} {error} onretry={() => retry++} variant="panel" rows={4}>
      {#if preview}
        {#if !registered}
          <p class="fpr-note" data-testid="flow-pr-unregistered">
            <Icon name="warning" size={13} /> This folder’s repository is not registered in Otto, so the pull request can’t be opened from here. Add it under Git, or open one by hand with these files.
          </p>
        {:else}
          <p class="fpr-dest" data-testid="flow-pr-destination">
            <Icon name="pr" size={13} /> <span class="mono">{preview.branch}</span> <span aria-hidden="true">→</span><span class="sr-only">into</span> <span class="mono">{preview.target_branch}</span>
            <span class="dim">in {preview.repository}</span>
          </p>
        {/if}

        {#if blocked.length > 0}
          <div class="fpr-blocked" data-testid="flow-pr-blocked">
            <p><Icon name="warning" size={13} /> {plural(blocked.length, 'file')} mix your own edits, made before or during the flow, with the flow’s. Open the pull request by hand.</p>
            <ul class="fpr-files">{#each blocked as f (f)}<li class="mono">{f}</li>{/each}</ul>
          </div>
        {/if}

        {#if registered && preview.target_missing}
          <p class="fpr-note" data-testid="flow-pr-target-missing">
            <Icon name="warning" size={13} /> <span>Couldn’t find <span class="mono">{preview.target_branch}</span> on origin or locally, so the commits this pull request would carry are unknown. Fetch it first.</span>
          </p>
        {/if}

        {#if completedTasks.length >= 2}
          <section class="fpr-subset" aria-label="Task subset selection" data-testid="flow-pr-subset">
            <div class="fpr-subset-head">
              <h5>Tasks in pull request</h5>
              <label class="fpr-subset-toggle">
                <input type="checkbox" checked={subsetMode} disabled={busy} onchange={(e) => toggleSubsetMode(e.currentTarget.checked)} />
                Select subset
              </label>
            </div>
            {#if subsetMode}
              <ul class="fpr-task-list">
                {#each completedTasks as t (t.id)}
                  <li>
                    <label>
                      <input type="checkbox" checked={selectedTaskIds.includes(t.id)} disabled={busy} onchange={() => toggleTask(t.id)} />
                      <span>#{t.seq} {t.title}</span>
                    </label>
                  </li>
                {/each}
              </ul>
              {#if isChangedSubset}
                <div class="field">
                  <label for="fpr-recheck">Isolated subset recheck command</label>
                  <input
                    id="fpr-recheck"
                    class="input mono"
                    dir="ltr"
                    bind:value={recheckCommand}
                    disabled={busy}
                    placeholder={derivedRechecks[0] ?? 'e.g. cargo test (required for subset)'}
                    data-testid="flow-pr-recheck-command"
                  />
                  {#if derivedRechecks.length > 0 && !recheckCommand.trim()}
                    <p class="dim fpr-hint">Derived recheck: <span class="mono">{derivedRechecks.join(' && ')}</span></p>
                  {:else if needsRecheckCmd}
                    <p class="fpr-note"><Icon name="warning" size={13} /> Provide an isolated recheck command before opening a subset pull request.</p>
                  {/if}
                </div>
              {/if}
            {/if}
          </section>
        {/if}

        {#if missingDeps.length > 0 || subsetError}
          <div class="fpr-blocked" data-testid="flow-pr-missing-deps">
            <p><Icon name="warning" size={13} /> {subsetError ?? 'The selected task subset is missing required prerequisite tasks.'}</p>
            {#if missingDeps.length > 0}
              <ul class="fpr-files">
                {#each missingDeps as dep (`${dep.task_id}:${dep.missing_dep_id}`)}
                  <li>{dep.reason}</li>
                {/each}
              </ul>
            {/if}
          </div>
        {/if}

        {#if staleClaims.length > 0}
          <div class="fpr-blocked" data-testid="flow-pr-stale-claims">
            <p><Icon name="warning" size={13} /> Verification claims drifted since completion and must be re-verified before opening a pull request:</p>
            <ul class="fpr-files">{#each staleClaims as claim (claim)}<li>{claim}</li>{/each}</ul>
          </div>
        {/if}

        {#if registered && blocked.length === 0}
          <div class="field">
            <label for="fpr-title">Title</label>
            <input dir="auto" id="fpr-title" class="input" bind:value={title} oninput={() => (userEditedText = true)} disabled={busy} />
          </div>
          <div class="field">
            <label for="fpr-desc">Description <span class="dim">(markdown)</span></label>
            <textarea dir="auto" id="fpr-desc" class="input" rows="6" bind:value={description} oninput={() => (userEditedText = true)} disabled={busy}></textarea>
          </div>
        {/if}

        <section aria-label="Files">
          <h5>{preview.files.length ? plural(preview.files.length, 'file') : 'No files'} {registered && blocked.length === 0 ? 'in one commit' : 'changed'}</h5>
          {#if preview.files.length}
            <ul class="fpr-files" data-testid="flow-pr-files">{#each preview.files as f (f)}<li class="mono">{f}</li>{/each}</ul>
          {:else}
            <p class="dim">The flow wrote no files.</p>
          {/if}
        </section>

        {#if registered && preview.commits_ahead.length}
          <section aria-label="Commits ahead" data-testid="flow-pr-ahead">
            <h5>Also included: {plural(preview.commits_ahead.length, 'commit')} not on {preview.target_branch}</h5>
            <ul class="fpr-files">{#each preview.commits_ahead as c (c)}<li class="mono">{c}</li>{/each}</ul>
          </section>
        {/if}

        {#if canCreate || busy}
          <!-- Outward: where it goes and who sees it, before the button does it. -->
          <p class="fpr-where dim">
            Creates <span class="mono">{preview.branch}</span> from your HEAD with only the flow’s changes, pushes it to origin and opens the pull request in {preview.repository}. Your checkout is not committed in or switched. Everyone with access to the repository can see the pull request.
          </p>
        {/if}
      {/if}
    </LoadState>
  </div>

  {#snippet footer()}
    {#if canCreate || busy}
      <label class="fpr-draft"><input type="checkbox" bind:checked={draft} disabled={busy} /> Open as draft</label>
    {/if}
    <button class="btn" disabled={busy} onclick={onclose}>{canCreate || busy ? 'Cancel' : 'Close'}</button>
    {#if canCreate || busy}
      <button class="btn primary" disabled={!canCreate} onclick={create} data-testid="flow-pr-create">{busy ? 'Opening…' : 'Open pull request'}</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .fpr {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .fpr-dest {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-s);
  }
  .fpr-note,
  .fpr-blocked p {
    display: flex;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-s);
  }
  .fpr-blocked {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    background: color-mix(in srgb, var(--warning) 12%, transparent);
    color: var(--text);
  }
  .fpr-blocked :global(svg),
  .fpr-note :global(svg) {
    flex: none;
    margin-top: 2px;
    color: var(--warning);
  }
  h5 {
    margin: 0 0 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .fpr-files {
    max-block-size: 140px;
    overflow: auto;
    margin: 0;
    padding: 0;
    list-style: none;
    font-size: var(--fs-s);
  }
  .fpr-files li {
    padding: 2px 0;
    overflow-wrap: anywhere;
  }
  .fpr-where {
    margin: 0;
    font-size: var(--fs-s);
  }
  .fpr-draft {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-inline-end: auto;
    font-size: var(--fs-s);
  }
  textarea {
    resize: vertical;
  }
  .fpr-subset {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .fpr-subset-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .fpr-subset-head h5 {
    margin: 0;
  }
  .fpr-subset-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpr-task-list {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-s);
  }
  .fpr-task-list label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .fpr-hint {
    margin: 2px 0 0;
    font-size: var(--fs-xs);
  }
</style>
