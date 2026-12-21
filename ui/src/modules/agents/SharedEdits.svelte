<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { Session } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import { getDateTimeFormat } from '../../lib/intlCache';
  import { lsSet } from '../../lib/storage';
  import { router } from '../../lib/router.svelte';
  import { loadIdeRuntimeSessionPort } from '../../lib/runtimeThreadPort';
  import { auth } from '../../lib/stores/auth.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { loadedEdits } from '../../lib/stores/loadedEdits.svelte';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import Badge from '../../lib/components/Badge.svelte';
  import { EDIT_MINUTES, editPatchGapReason, sharedEdits, type OverlapAssessment } from './editOverlap';
  import { normalizeTurnId, requestTurnFocus } from './turnFocus';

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
  const windowFmt = getDateTimeFormat(undefined, { timeStyle: 'short' });
  const windowRange = $derived(`${windowFmt.format(new Date(result.since))}–${windowFmt.format(new Date(result.until))}`);
  let comparing = $state('');
  let opening = $state(false);
  let disposed = false;
  onDestroy(() => { disposed = true; });

  function statusLabel(assessment: OverlapAssessment): string {
    if (assessment.status === 'overlap' && assessment.range) {
      return assessment.range.start === assessment.range.end
        ? 'Overlap on line ' + assessment.range.start
        : `Overlap on lines ${assessment.range.start}–${assessment.range.end}`;
    }
    if (assessment.status === 'unprovable') return 'Overlap unprovable';
    return 'Shared file · separate lines';
  }
  function statusTone(assessment: OverlapAssessment): 'warn' | 'info' | 'neutral' {
    if (assessment.status === 'overlap') return 'warn';
    if (assessment.status === 'unprovable') return 'info';
    return 'neutral';
  }
  function editGapLabel(edit: Shared['owners'][number]['edits'][number]): string {
    const gap = editPatchGapReason(edit);
    if (!gap) return '';
    switch (gap) {
      case 'binary_file': return ' · Binary diff';
      case 'renamed_path': return ' · Renamed path';
      case 'elided_patch': return ' · Patch detail omitted';
      case 'truncated_patch': return ' · Patch truncated';
      case 'missing_patch': return ' · No patch recorded';
      case 'delete_only_hunk': return ' · Deletion-only hunk';
      case 'malformed_patch': return ' · Incomplete hunk';
    }
  }
  function openTurn(session: Session, turnId?: string | null): void {
    const cleanTurn = normalizeTurnId(turnId);
    if (cleanTurn) {
      if (session.meta?.runtime !== 'structured') lsSet(`otto_pane_view:${session.id}`, 'chat');
      requestTurnFocus(session.id, cleanTurn);
    }
    onopen(session);
    onclose();
  }
  function note(file: Shared): string {
    const people = file.owners.map(o => o.session.title).join(', ');
    const relative = file.path.slice(file.checkout.length + 1);
    return `${people} edited ${relative}. ${statusLabel(file.overlap)}. ${file.overlap.explanation} Please agree who will edit it next.`;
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
      {result.shared.length ? 'Shared edits' : 'No shared edits recorded'} · Last {EDIT_MINUTES} minutes ({windowRange}) · {result.loaded} loaded conversations
    {/if}
  </p>
  {#each result.shared as file (file.key)}
    {@const expanded = comparing === file.key}
    <div class="record" data-testid="shared-edit" data-overlap-status={file.overlap.status}>
      <div class="summary">
        <div class="summary-meta">
          <div class="headline">
            <Badge tone={statusTone(file.overlap)} label={statusLabel(file.overlap)} />
            <bdi class="file-path">{file.path.slice(file.checkout.length + 1)}</bdi>
          </div>
          <div dir="auto">{file.owners.map(o => o.session.title).join(' · ')}</div>
          {#if file.overlap.status === 'unprovable'}
            <p class="explain">{file.overlap.explanation}</p>
          {/if}
        </div>
        <button type="button" class="btn small" aria-expanded={expanded}
          onclick={() => (comparing = expanded ? '' : file.key)}>{expanded ? 'Hide comparison' : 'Compare edits'}</button>
      </div>
      {#if expanded}
        <p dir="auto">{file.checkout}</p>
        <p class="explain">{file.overlap.explanation} Line numbers come from recorded patches within the last {EDIT_MINUTES} minutes ({windowRange}); later edits can shift them.</p>
        <div class="owners">
          {#each file.owners as owner (owner.session.id)}
            <div class="owner">
              <button type="button" class="btn small" onclick={() => onopen(owner.session)}>Open <bdi>{owner.session.title}</bdi></button>
              {#each owner.edits as edit}
                {@const targetTurn = normalizeTurnId(edit.turn)}
                <div class="edit-head">
                  <span>{rel(edit.time)}{editGapLabel(edit)}</span>
                  {#if targetTurn}
                    <button
                      type="button"
                      class="btn small ghost"
                      title="Open conversation for turn {targetTurn}"
                      data-turn-target={targetTurn}
                      onclick={() => openTurn(owner.session, targetTurn)}
                    >Open turn</button>
                  {:else}
                    <button
                      type="button"
                      class="btn small ghost"
                      title="Open session (no turn identifier recorded)"
                      onclick={() => openTurn(owner.session, null)}
                    >Open session</button>
                  {/if}
                </div>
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
  .summary-meta { min-inline-size: 0; flex: 1 1 240px; }
  .headline { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); margin-block-end: var(--sp-1); }
  .file-path { font-weight: 600; color: var(--text); }
  .explain { font-size: var(--fs-s); color: var(--text-dim); margin-block: var(--sp-1); }
  .edit-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--sp-2); margin-block: var(--sp-2) var(--sp-1); font-size: var(--fs-s); color: var(--text-dim); }
  .summary, .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); }
  .summary { justify-content: space-between; }
  .owners { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 270px), 1fr)); gap: var(--sp-3); }
  .owner { min-inline-size: 0; }
  .owner button { max-inline-size: 100%; }
  .owner bdi { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  pre { max-block-size: 33dvh; overflow: auto; font-size: var(--fs-s); margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; color: var(--text); user-select: text; }
</style>
