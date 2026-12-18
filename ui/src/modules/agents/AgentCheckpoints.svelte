<script lang="ts">
  import { formatDateTime, formatTime } from '../../lib/intlCache';
  import { onDestroy, onMount } from 'svelte';
  import { ApiError } from '../../lib/api/client';
  import type { Session } from '../../lib/api/types';
  import { workflowCheckpointPage } from '../../lib/api/workflows';
  import { copyWithToast } from '../../lib/clipboard';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { isSecretIdePath } from '../../lib/components/cm-ide-drafts';
  import { confirmer } from '../../lib/confirm.svelte';
  import { router } from '../../lib/router.svelte';
  import { loadIdeRuntimeSessionPort } from '../../lib/runtimeThreadPort';
  import { auth } from '../../lib/stores/auth.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { loadedEdits } from '../../lib/stores/loadedEdits.svelte';
  import { delegatedParentId } from '../../lib/stores/sessionBuckets';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { checkpoints, contested } from './agentCheckpoint';
  import { previewFile, saveCheckpoint, type Preview, type Receipt } from './agentCheckpointFiles';
  import { localEditFiles } from './editOverlap';
  import { matchesEdit, type EditReference, type EditRevision } from './editReference';

  let { rows, onclose, onback, onbusy, target }: {
    target?: EditReference;
    rows: { session: Session; stale: boolean }[];
    onclose: () => void;
    onback: () => void;
    onbusy: (value: boolean) => void;
  } = $props();

  // Pin the resolved revision only while reviewing it. A layout change may
  // rebuild the projection with fresh JS objects for the very same event.
  let revision = $state.raw<EditRevision>();
  const edits = $derived.by(() => {
    const workspace = ws.currentId;
    const actor = auth.me?.id;
    if (!workspace || !actor || auth.isImpersonating) return [];
    const repos = [...git.repos, ...git.allRepos].filter(r => r.workspace_id === workspace);
    const root = ws.current?.root_path?.replace(/\/+$/, '');
    const { files } = localEditFiles(rows.filter(r => r.session.workspace_id === workspace), repos, {
      transcript(id) {
        const c = transcript.peek(id);
        return c && !c.missed && !c.error && !c.unavailable ? c.turns : undefined;
      },
      runtime: loadedEdits.runtime,
    }, Date.now());
    return [...files.values()].flatMap(file => {
      const { path, checkout } = file;
      if (isSecretIdePath(path) || !(root && path.startsWith(root + '/') || repos.some(r => r.path === checkout))) return [];
      return [...file.owners.values()].flatMap(o => o.edits.filter(e => e.patch && !e.truncated && e.turn && e.tool).map(e => ({
        session: o.session, edit: e, path, root: checkout, workspace, actor,
        key: JSON.stringify([o.session.id, e.turn, e.tool, checkout, path]),
        owners: file.owners,
      })));
    // Resolve the source after checking all owners so a targeted review
    // cannot skip an overlap warning or fall through to an unrelated edit.
    }).filter(r => !target || matchesEdit(target, revision, r)).sort((a, b) => b.edit.time - a.edit.time);
  });
  let key = $state('');
  let index = $state(0);
  const record = $derived(edits.find(r => r.key === key) ?? (!key ? edits[0] : undefined));
  $effect(() => {
    if (target && !revision && record?.edit.patch) {
      revision = { key: record.key, patch: record.edit.patch, time: record.edit.time };
    }
  });
  const chunks = $derived(record ? checkpoints(record.edit.patch, record.edit.path) : []);
  const selection = $derived(record && chunks[index] && { ...record, chunk: chunks[index] });
  type Selected = NonNullable<typeof selection>;
  let active = $state.raw<Selected>();
  let preview = $state.raw<Preview>();
  let receipt = $state.raw<Receipt>();
  let related = $state('');
  let error = $state('');
  let loading = $state(false);
  let saving = $state(false);
  let controller: AbortController | undefined;
  let disposed = false;
  let back: HTMLButtonElement;
  onMount(() => { back.focus(); });
  onDestroy(() => { disposed = true; controller?.abort(); });

  const disputed = $derived(selection && contested(selection.chunk, selection.edit, selection.owners.values()));
  function matches(r: Selected) {
    return !disposed && !disputed && r.key === selection?.key && r.edit.time === selection.edit.time && r.edit.patch === selection.edit.patch &&
      r.chunk.line === selection.chunk.line && r.actor === auth.me?.id && !auth.isImpersonating &&
      r.workspace === ws.currentId && ws.myRole !== 'viewer' && auth.can('agents', 'edit');
  }
  function clear() {
    controller?.abort();
    active = preview = receipt = undefined;
    loading = false;
    related = error = '';
  }
  async function workflow(r: Selected, signal: AbortSignal) {
    const id = r.session.meta?.run_id;
    if (typeof id !== 'string' || !id || !auth.can('workflows', 'view')) return '';
    // A workflow reference is optional. Follow the summary cursor without
    // delaying local recovery indefinitely or continuing after selection.
    const lookup = new AbortController();
    const stop = () => lookup.abort();
    const timer = setTimeout(stop, 2000);
    signal.addEventListener('abort', stop, { once: true });
    try {
      const seen = new Set<string>();
      let cursor: string | undefined;
      let generation: number | undefined;
      while (!lookup.signal.aborted && matches(r) && auth.can('workflows', 'view')) {
        const page = await workflowCheckpointPage(id, cursor, lookup.signal);
        generation ??= page.generation;
        if (lookup.signal.aborted || generation !== page.generation || !auth.can('workflows', 'view')) break;
        const step = page.items.find(s => s.thread_id === r.session.id);
        if (step) return `Related workflow step · ${id} · ${step.node_id} · iteration ${step.iteration}`;
        if (!page.next_cursor || seen.has(page.next_cursor)) break;
        cursor = page.next_cursor;
        seen.add(cursor);
      }
    } catch { /* A workflow can expire independently of its edits. */ }
    finally {
      clearTimeout(timer);
      signal.removeEventListener('abort', stop);
    }
    return '';
  }
  function problem(e: unknown) {
    return e instanceof Error && !(e instanceof ApiError) ? e.message : 'Check the file path and your workspace access.';
  }
  async function inspect(r: Selected) {
    if (saving || !matches(r)) return;
    clear();
    active = r;
    key = r.key;
    const { signal } = controller = new AbortController();
    loading = true;
    try {
      const [value, ref] = await Promise.all([previewFile(r, signal), workflow(r, signal)]);
      if (!signal.aborted && matches(r)) { preview = value; related = ref; }
    } catch (e) {
      if (!signal.aborted) { error = problem(e); loading = false; controller?.abort(); }
    } finally {
      if (!signal.aborted) loading = false;
    }
  }
  function label(r: Selected) {
    const parent = delegatedParentId(r.session);
    return [r.session.id, r.edit.turn, r.edit.tool, 'line ' + r.chunk.line, parent && 'parent ' + parent,
      auth.can('workflows', 'view') && related].filter(Boolean).join(' · ');
  }
  async function restore(r: Selected, value: Preview) {
    if (saving || !matches(r)) return;
    saving = true;
    onbusy(true);
    try {
      if (!await confirmer.ask(
        `Replace lines ${span(r)} in ${r.path} with the previewed text? Otto will save recovery copies in Local History. Sent messages, pushes and workflow actions stay unchanged.`,
        { title: 'Restore selected edit?', confirmLabel: 'Restore lines', danger: true },
      )) return;
      receipt = await saveCheckpoint(r, value, label(r), () => {
        if (!matches(r)) throw new Error('The original session or checkpoint is no longer available.');
      });
    } catch (e) {
      preview = undefined;
      error = problem(e);
    } finally {
      saving = false;
      onbusy(false);
    }
  }
  async function draft(r: Selected) {
    try {
      const bridge = await loadIdeRuntimeSessionPort();
      if (!matches(r) || saving) return;
      bridge.threads.startNewThread({ workspaceId: r.workspace, cwd: r.root });
      onclose();
      router.go('threads');
    } catch (e) { toastError('Couldn’t open a thread draft', e); }
  }
  function span(r: Selected) {
    return r.chunk.line + '–' + (r.chunk.line + r.chunk.after.length - 1);
  }
</script>

<section aria-label="File checkpoints">
  <header>
    <button class="btn small" type="button" bind:this={back} disabled={saving} onclick={onback}>{target ? 'Back to summary' : 'Back to sessions'}</button>
    <strong>File checkpoints</strong>
  </header>
  <p>Recorded edits from loaded conversations in this workspace. Only complete local text changes can be restored.</p>
  {#if !edits.length}
    <p>{target ? 'This edit is no longer available as a local checkpoint. Return to the summary to review the recorded event.' : 'Open a conversation with a recorded edit to inspect its changes.'}</p>
  {:else}
    <label>Recorded edit
      <select class="input" value={record?.key ?? ''} disabled={saving} onchange={e => { clear(); index = 0; key = e.currentTarget.value; }}>
        {#each edits as r}
          <option value={r.key}>{r.session.title} · {r.path.slice(r.root.length + 1)} · {formatTime(r.edit.time)}</option>
        {/each}
      </select>
    </label>
    {#if !record || (active && !disputed && !matches(active))}
      <p>The selected edit is no longer available. Reopen File checkpoints to refresh.</p>
    {:else if !selection}
      <p>This edit needs manual review. Otto requires a complete patch for one existing file.</p>
    {:else}
      {@const r = selection}
      <p dir="auto">{r.path}<br />{r.session.title} · {formatDateTime(r.edit.time)} · Turn {r.edit.turn}</p>
      {#if chunks.length > 1}
        <label>Change
          <select class="input" value={String(index)} disabled={saving} onchange={e => { clear(); index = Number(e.currentTarget.value); }}>
            {#each chunks as chunk, i}
              <option value={String(i)}>Lines {chunk.line}–{chunk.line + chunk.after.length - 1}</option>
            {/each}
          </select>
        </label>
      {/if}
      {#if disputed}
        <p>Another edit was recorded that may overlap. Compare the file manually.</p>
      {:else}
      {#if !preview && !loading && !error}
        <div><button type="button" class="btn primary" onclick={() => inspect(r)}>Preview restore</button></div>
      {/if}
      <LoadState what="checkpoint" variant="compact" {loading} {error} errorTitle="Restore unavailable" empty={!preview} onretry={() => inspect(r)}>
        {#if preview}
          {@const value = preview}
          {#if related && auth.can('workflows', 'view')}<p>{related}</p>{/if}
          {#if receipt}
            <strong>Restored lines {span(r)}</strong>
            <p>Local History · Before {receipt.before} · After {receipt.after || 'label unavailable, check the saved file'}</p>
          {:else}
            <div class="pair">
              <div><strong>Current lines {span(r)}</strong><pre>{r.chunk.after.join('\n')}</pre></div>
              <div><strong>After restore</strong><pre>{r.chunk.before.join('\n')}</pre></div>
            </div>
            <p>Other lines stay unchanged. Restoring cannot undo sent messages, pushes, deployments or workflow actions.</p>
          {/if}
          <footer>
            {#if !receipt}
              <button type="button" class="btn primary" disabled={saving} onclick={() => restore(r, value)}>{saving ? 'Checking…' : 'Restore selected edit…'}</button>
            {/if}
            <button type="button" class="btn small" disabled={saving} onclick={() => copyWithToast([r.path, label(r), value.file.sha256, receipt?.before, receipt?.after, receipt?.sha].filter(Boolean).join('\n'), 'Checkpoint reference')}>Copy reference</button>
            <button type="button" class="btn small" disabled={saving} onclick={() => draft(r)}>New thread draft…</button>
          </footer>
        {/if}
      </LoadState>
      {/if}
    {/if}
  {/if}
  <span class="sr-only" role="status">{receipt ? 'Restore saved.' : ''}</span>
</section>

<style>
  section, label { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-2); overflow-wrap: anywhere; }
  header, footer { display: flex; flex-wrap: wrap; gap: var(--sp-2); align-items: center; }
  select { inline-size: 100%; min-inline-size: 0; }
  p { margin: 0; user-select: text; }
  strong { color: var(--text); font-size: var(--fs-m); }
  .pair > div { min-inline-size: 0; }
  .pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr)); gap: var(--sp-2); }
  pre { margin-block: var(--sp-2); max-block-size: 20vh; overflow: auto; background: var(--hover); color: var(--text); padding: var(--sp-2); white-space: pre-wrap; user-select: text; }
  .pair > div:first-child pre { border-inline-start: 3px solid var(--warning); }
  .pair > div:last-child pre { border-inline-start: 3px solid var(--success); }
  footer { margin-block-start: var(--sp-3); }
</style>
