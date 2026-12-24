<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { Session } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import { router } from '../../lib/router.svelte';
  import { loadIdeRuntimeSessionPort } from '../../lib/runtimeThreadPort';
  import { auth } from '../../lib/stores/auth.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { loadedEdits } from '../../lib/stores/loadedEdits.svelte';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { EDIT_MINUTES, sharedEdits } from './editOverlap';

  let { rows, onclose, onopen }: {
    rows: { session: Session; stale: boolean }[];
    onclose: () => void;
    onopen: (session: Session) => void;
  } = $props();
  const candidates = $derived(rows.filter(({ session: s }) =>
    s.kind === 'agent' && (s.provider !== 'shell' || typeof s.meta?.nested_provider === 'string' || s.meta?.runtime === 'structured'),
  ));
  const result = $derived.by(() => {
    // Expire records while the sheet stays open, without a per-sheet timer.
    nowMinute();
    return sharedEdits(candidates, [...git.repos, ...git.allRepos], {
      transcript(id) {
        const c = transcript.peek(id);
        return c && !c.missed && !c.error && !c.unavailable ? c.turns : undefined;
      },
      runtime: loadedEdits.runtime,
    }, Date.now());
  });
  type Shared = typeof result.shared[number];
  let comparing = $state('');
  let opening = $state(false);
  let disposed = false;
  onDestroy(() => { disposed = true; });

  function rangeLabel(range: Shared['range']): string {
    if (!range) return 'Shared file';
    return range.start === range.end ? 'Overlap on line ' + range.start : `Overlap on lines ${range.start}–${range.end}`;
  }
  function note(file: Shared): string {
    const people = file.owners.map(o => o.session.title).join(', ');
    const relative = file.path.slice(file.checkout.length + 1);
    return `${people} edited ${relative}. ${rangeLabel(file.range)}. Please agree who will edit it next.`;
  }
  function canStart(file: Shared): boolean {
    return file.owners[0].session.workspace_id === ws.currentId && ws.myRole !== 'viewer' && auth.can('agents', 'edit');
  }
  async function newThread(file: Shared) {
    if (opening || !canStart(file)) return;
    opening = true;
    try {
      const bridge = await loadIdeRuntimeSessionPort();
      if (disposed || !canStart(file) || !result.shared.some(f => f.key === file.key)) return;
      bridge.threads.startNewThread({ workspaceId: ws.currentId, cwd: file.checkout });
      onclose();
      router.go('threads');
    } catch (error) {
      if (!disposed) toastError('Couldn’t open the thread draft', error);
    } finally {
      opening = false;
    }
  }
</script>

<section aria-label="Shared edits" hidden={candidates.length < 2}>
  <p role="status">
    {#if candidates.every(r => r.stale)}
      Shared edit checks will resume when sessions reconnect.
    {:else if result.loaded < 2}
      Open two agent conversations to compare their recent edits.
    {:else}
      {result.shared.length ? 'Shared edits' : 'No shared edits recorded'} · Last {EDIT_MINUTES} minutes · {result.loaded} loaded conversations
    {/if}
  </p>
  {#each result.shared as file (file.key)}
    {@const expanded = comparing === file.key}
    <div class="record" data-testid="shared-edit">
      <div class="summary">
        <div>
          <strong class:warning={!!file.range}>{rangeLabel(file.range)}</strong>
          <bdi>{file.path.slice(file.checkout.length + 1)}</bdi>
          <div dir="auto">{file.owners.map(o => o.session.title).join(' · ')}</div>
        </div>
        <button type="button" class="btn small" aria-expanded={expanded}
          onclick={() => (comparing = expanded ? '' : file.key)}>{expanded ? 'Hide comparison' : 'Compare edits'}</button>
      </div>
      {#if expanded}
        <p dir="auto">{file.checkout}</p>
        <p>Line numbers come from recorded patches. Later edits can shift them.</p>
        <div class="owners">
          {#each file.owners as owner (owner.session.id)}
            <div class="owner">
              <button type="button" class="btn small" onclick={() => onopen(owner.session)}>Open <bdi>{owner.session.title}</bdi></button>
              {#each owner.edits as edit}
                <p>{rel(edit.time, { long: true })}{edit.patch ? '' : ' · No patch recorded'}</p>
                {#if edit.patch}<pre dir="ltr">{edit.patch}</pre>{/if}
              {/each}
            </div>
          {/each}
        </div>
        <p>{note(file)}</p>
        <div class="actions">
          <button type="button" class="btn small" onclick={() => void copyWithToast(note(file), 'coordination note')}>Copy coordination note</button>
          {#if canStart(file)}
            <button type="button" class="btn small" disabled={opening} onclick={() => void newThread(file)}>Open thread draft…</button>
          {/if}
        </div>
        {#if canStart(file)}
          <p>For Git projects, choose New worktree in the draft’s checkout menu. Existing sessions stay in place.</p>
        {/if}
      {/if}
    </div>
  {/each}
</section>

<style>
  section { margin-block: var(--sp-2); overflow-wrap: anywhere; }
  p { margin-block: var(--sp-2); }
  .record { padding: var(--sp-3); background: var(--surface-2); border-radius: var(--radius-m); margin-block: var(--sp-2); }
  strong { color: var(--text); margin-inline-end: var(--sp-2); }
  .warning { color: var(--warning); }
  .summary, .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .summary { justify-content: space-between; }
  .owners { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 270px), 1fr)); gap: var(--sp-3); }
  .owner { min-inline-size: 0; }
  .owner button { max-inline-size: 100%; }
  .owner bdi { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  pre { max-block-size: 33dvh; overflow: auto; font-size: var(--fs-s); margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; color: var(--text); user-select: text; }
</style>
