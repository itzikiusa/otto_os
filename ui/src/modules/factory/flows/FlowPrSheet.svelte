<script lang="ts">
  // Flow Monitor › Summary › Create pull request: what the PR would hold —
  // destination, branch, files, commits that ride along — with an editable
  // title and description, before anything is sent. Files that mixed the
  // person's uncommitted edits with the run's refuse the PR; a repository
  // Otto does not know gets a plain line and the changed files.
  import type { FlowPullRequest, FlowPullRequestPreview } from '../../../lib/api/types';
  import { applyFlowBranch, createFlowPullRequest, previewFlowPullRequest } from '../../../lib/api/thread-flows';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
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
    /** The run's own branch; null for runs that worked in the checkout. */
    branch?: string | null;
    onclose: () => void;
    oncreated: (pr: FlowPullRequest) => void;
  }
  let { runId, repo, branch = null, onclose, oncreated }: Props = $props();
  const scope = $derived(repo ? { repo } : {});

  let preview = $state.raw<FlowPullRequestPreview | null>(null);
  let error = $state<string | null>(null);
  let retry = $state(0);
  let title = $state('');
  let description = $state('');
  let draft = $state(false);
  let busy = $state(false);

  $effect(() => {
    void retry;
    let alive = true;
    error = null;
    previewFlowPullRequest(runId, scope)
      .then((p) => {
        if (!alive) return;
        preview = p;
        title = p.title;
        description = p.description;
      })
      .catch((e) => {
        if (alive) error = loadErrorText(e);
      });
    return () => {
      alive = false;
    };
  });

  const blocked = $derived(preview?.blocked_files ?? []);
  const registered = $derived(!!preview?.repo_id);
  const canCreate = $derived(!!preview && registered && blocked.length === 0 && !preview.target_missing && preview.files.length > 0 && title.trim() !== '' && !busy);
  const dirty = $derived(!!preview && (title !== preview.title || description !== preview.description));

  /** Bring the run's branch into the person's checkout: asked first, never forced. */
  async function applyToCheckout(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const plan = await applyFlowBranch(runId, { ...scope, dry_run: true });
      if (plan.blocked) {
        toasts.error('Can’t apply to your checkout', plan.blocked);
        return;
      }
      if (plan.mode === 'up_to_date') {
        toasts.info(`Your checkout already has ${plan.branch}.`);
        return;
      }
      const how = plan.mode === 'fast_forward' ? 'moves forward to' : 'gets a merge commit of';
      const where = plan.checkout_branch ?? 'its detached HEAD';
      const ok = await confirmer.ask(
        `${where} in ${plan.checkout} ${how} ${plan.branch} (${plural(plan.files.length, 'file')}). Nothing is pushed.`,
        { title: 'Apply to your checkout?', confirmLabel: 'Apply' },
      );
      if (!ok) return;
      const done = await applyFlowBranch(runId, { ...scope, dry_run: false });
      toasts.success(`Applied ${done.branch} to your checkout`);
    } catch (e) {
      toastError('Couldn’t apply to your checkout', e);
    } finally {
      busy = false;
    }
  }

  async function create(): Promise<void> {
    if (!canCreate) return;
    busy = true;
    try {
      oncreated(await createFlowPullRequest(runId, { ...scope, title: title.trim(), description, draft, head: preview?.head }));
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
        {#if branch}
          <p class="fpr-note dim" data-testid="flow-pr-branch">
            <Icon name="branch" size={13} /> <span>The flow worked on its own branch <span class="mono">{branch}</span>; check it out in Git, or apply it to your checkout.</span>
          </p>
        {/if}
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

        {#if registered && blocked.length === 0}
          <div class="field">
            <label for="fpr-title">Title</label>
            <input dir="auto" id="fpr-title" class="input" bind:value={title} disabled={busy} />
          </div>
          <div class="field">
            <label for="fpr-desc">Description <span class="dim">(markdown)</span></label>
            <textarea dir="auto" id="fpr-desc" class="input" rows="6" bind:value={description} disabled={busy}></textarea>
          </div>
        {/if}

        <section aria-label="Files">
          <h5>{preview.files.length ? plural(preview.files.length, 'file') : 'No files'} {registered && blocked.length === 0 && !branch ? 'in one commit' : 'changed'}</h5>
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
            {#if branch}
              Pushes the flow’s own branch <span class="mono">{preview.branch}</span> to origin as it is and opens the pull request in {preview.repository}. Your checkout is not touched. Everyone with access to the repository can see the pull request.
            {:else}
              Creates <span class="mono">{preview.branch}</span> from your HEAD with only the flow’s changes, pushes it to origin and opens the pull request in {preview.repository}. Your checkout is not committed in or switched. Everyone with access to the repository can see the pull request.
            {/if}
          </p>
        {/if}
      {/if}
    </LoadState>
  </div>

  {#snippet footer()}
    {#if canCreate || busy}
      <label class="fpr-draft"><input type="checkbox" bind:checked={draft} disabled={busy} /> Open as draft</label>
    {/if}
    {#if branch && preview}
      <button class="btn" disabled={busy} onclick={applyToCheckout} data-testid="flow-pr-apply" title="Merge the flow’s branch into your checkout, only if nothing conflicts">Apply to my checkout</button>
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
</style>
