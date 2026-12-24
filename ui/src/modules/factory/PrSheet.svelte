<script lang="ts">
  // The Open pull request sheet: outward-facing, so it always says WHERE it
  // goes (repository, base ← head), WHAT is sent (an editable title and body,
  // the files, and any file that mixes the person's edits with the run's —
  // these block opening) and WHO sees it, and the
  // button names the action. Driven by GET /pull-request/preview; the submit
  // carries `head_guard` so a branch that moved since the preview is refused.
  import { untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toasts } from '../../lib/toast.svelte';
  import * as factoryApi from '../../lib/api/factory';
  import type { FactoryItemDetail, FactoryPrPreview } from '../../lib/api/types';
  import { factory } from './factoryStore.svelte';
  import { prFailure } from './factoryRun';
  import Notice from '../../lib/components/Notice.svelte';
  import { keyAt } from '../../lib/eachKeys';

  interface Props {
    item: FactoryItemDetail;
    /** The repository's folder in a run that changed several. */
    repo?: string;
    onclose: () => void;
  }
  let { item, repo = '', onclose }: Props = $props();
  const several = $derived((item.pr_repos?.length ?? 0) > 1);
  const uid = $props.id();
  let preview = $state.raw<FactoryPrPreview | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(true);
  let title = $state('');
  let body = $state('');
  let draft = $state(false);
  let busy = $state(false);
  let failure = $state.raw<ReturnType<typeof prFailure> | null>(null);
  const known = $derived(item.findings.filter((f) => f.status === 'accepted'));

  async function load(): Promise<void> {
    loading = true;
    error = null;
    try {
      const p = await factoryApi.previewFactoryPr(item.id, repo);
      preview = p;
      title = p.title;
      body = p.body;
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      loading = false;
    }
  }
  // Once: a live update of the item must not replace what the person typed.
  untrack(() => void load());

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!preview?.can_open || busy || !title.trim()) return;
    const to = repo;
    busy = true;
    failure = null;
    try {
      const d = await factoryApi.openFactoryPr(item.id, { title: title.trim(), body, draft, head_guard: preview.head_guard, ...(to ? { repo: to } : {}) });
      factory.put(d);
      const pr = d.pr_repos?.length ? d.pr_repos.find((r) => r.repo === to)?.pr : d.pr;
      toasts.success(pr ? `Opened pull request #${pr.number}` : 'Pull request opened');
      onclose();
    } catch (err) {
      failure = prFailure(loadErrorText(err));
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Open pull request" width={640} {onclose} dismissable={!busy}>
  <LoadState what="the pull request preview" {loading} {error} empty={!preview} onretry={() => void load()}>
    {#if preview}
      <form id="{uid}-f" class="pr" onsubmit={submit} data-testid="pr-sheet">
        <section class="sec">
          <h3 class="h">Where it goes</h3>
          <p class="line"><span dir="ltr">{preview.repository}</span> · <code class="mono" dir="ltr">{preview.base} ← {preview.head}</code></p>
          {#if several}<p class="line dim">This run changed several repositories. This pull request holds only what changed here; the description is about the whole run, so edit it to fit.</p>{/if}
        </section>
        <section class="sec">
          <h3 class="h">What is sent</h3>
          <div class="field"><label for="{uid}-t">Title</label><input id="{uid}-t" class="input" dir="auto" bind:value={title} required /></div>
          <div class="field"><label for="{uid}-b">Description</label><textarea id="{uid}-b" class="input" rows="8" dir="auto" bind:value={body}></textarea></div>
          <details>
            <summary>{preview.files.length} changed {preview.files.length === 1 ? 'file' : 'files'}</summary>
            <ul class="files">{#each preview.files as f (f.path)}<li class="mono" dir="ltr">{f.path} <span class="add">+{f.additions}</span> <span class="del">−{f.deletions}</span></li>{/each}</ul>
          </details>
          {#if preview.blocked_files.length}
            <div class="warn" role="note" data-testid="pr-blocked">
              <strong>Can’t open yet:</strong> these files mix your own edits with the run’s. Commit or revert them, then preview again.
              <ul class="files">{#each preview.blocked_files as f, i (keyAt(f, i))}<li class="mono" dir="ltr">{f}</li>{/each}</ul>
            </div>
          {/if}
        </section>
        {#if known.length}
          <section class="sec" data-testid="pr-known-issues">
            <h3 class="h">Known issues it goes out with</h3>
            <ul class="files">{#each known as f (f.id)}<li dir="auto">{f.title}{#if f.file}{' '}<span class="mono" dir="ltr">{f.file}{f.line ? `:${f.line}` : ''}</span>{/if}</li>{/each}</ul>
          </section>
        {/if}
        <section class="sec">
          <h3 class="h">Who sees it</h3>
          <p class="line" dir="auto">{preview.visibility}</p>
          <div class="draft"><Switch checked={draft} onchange={(v) => (draft = v)} label="Open as a draft" /> <span>Open as a draft</span></div>
        </section>
        {#if !preview.can_open}<p class="reason" data-testid="pr-reason">{preview.reason ?? 'This pull request can’t be opened yet.'}</p>{/if}
        {#if failure}
          <Notice tone="danger" title="Couldn’t open the pull request." testid="pr-failure">{failure.words}{#if failure.raw}<details><summary>What Git said</summary><pre class="raw mono" dir="ltr">{failure.raw}</pre></details>{/if}</Notice>
        {/if}
      </form>
    {/if}
  </LoadState>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose} disabled={busy}>Cancel</button>
    <button type="submit" form="{uid}-f" class="btn primary" data-testid="pr-open" disabled={busy || !preview?.can_open || !title.trim()} title={preview && !preview.can_open ? (preview.reason ?? undefined) : undefined}>
      {draft ? 'Open draft pull request' : 'Open pull request'}
    </button>
  {/snippet}
</Modal>

<style>
  .pr { display: flex; flex-direction: column; gap: var(--sp-6); }
  .sec { display: flex; flex-direction: column; gap: var(--sp-3); }
  .h { margin: 0; font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  .line { margin: 0; font-size: var(--fs-m); overflow-wrap: anywhere; }
  .dim { color: var(--text-dim); font-size: var(--fs-s); }
  .files { list-style: none; margin: var(--sp-2) 0 0; padding: 0; font-size: var(--fs-s); display: flex; flex-direction: column; gap: var(--sp-1); overflow-wrap: anywhere; }
  details { font-size: var(--fs-m); }
  .warn { padding: var(--sp-4) var(--sp-5); border-radius: var(--radius-m); background: var(--warning-soft); font-size: var(--fs-s); }
  .draft { display: flex; gap: var(--sp-4); align-items: center; font-size: var(--fs-m); }
  .reason { margin: 0; color: var(--warning); font-size: var(--fs-m); }
  .add { color: var(--success); }
  .del { color: var(--danger); }
  .raw { margin: var(--sp-2) 0 0; font-size: var(--fs-s); white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
