<script lang="ts">
  // Diff pane for ThreadChangesTab.svelte: unified/split hunks, working diff
  // side switcher for partially staged files (OT-13.26), hunk-level stage/unstage,
  // inline review notes, and bindable scroll container for OT-03.30.
  import { tick } from 'svelte';
  import type { DiffLine, DiffResp, Repo } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { ensureHljs, highlightLine, langFromPath } from '../../lib/hl';
  import { plural } from '../../lib/plural';
  import { codeWrap } from '../../lib/stores/codeWrap.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import { indexNotesByLine, notesForLine, windowHunks } from './changesHelpers';
  import type { EnrichedChangeRow, WorkingDiffSide } from './changesOwnership';
  import DiffNoteCard from './DiffNoteCard.svelte';
  import DiffNoteEditor from './DiffNoteEditor.svelte';
  import { diffContext, diffHeader, type ComposerContext } from './runtime/composerContext';
  import type { NoteAnchor, ReviewDrafts } from './runtime/reviewDrafts.svelte';
  import { isOutdated, noteAnchor, noteWhere, type ReviewNote } from './runtime/reviewNotes';
  import { reviewNotes } from './runtime/reviewNotes.svelte';

  export type DiffAnchor = NoteAnchor;

  interface Props {
    repo: Repo;
    threadId: string | null;
    diffTarget: string | null;
    selectedPath: string | null;
    selectedWorkingRow: EnrichedChangeRow | null;
    activeScope: 'working' | 'commits';
    workingDiffSide: WorkingDiffSide;
    onworkingdiffside: (side: WorkingDiffSide) => void;
    diffMode: 'unified' | 'split';
    diffResp: DiffResp | null;
    diffLoading: boolean;
    diffError: string | null;
    liveAmbiguous: boolean;
    filteredCount: number;
    hunkBusy: boolean;
    unfinished: ReviewDrafts;
    lineStep: number;
    pending?: { hunk: number; from: number; to: number } | null;
    anchor?: DiffAnchor | null;
    lineBudget?: number;
    hunkCursor?: number;
    paneEl?: HTMLDivElement | null;
    onretry: () => void;
    onloadfull: () => void;
    onstepfile: (delta: -1 | 1) => void;
    onstagehunk: (hunkIdx: number, hunkHeader: string, op: 'stage' | 'unstage') => void;
    onseparateundo?: () => void;
    oncontext?: (context: ComposerContext, threadId: string) => boolean;
  }

  let {
    repo,
    threadId,
    diffTarget,
    selectedPath,
    selectedWorkingRow,
    activeScope,
    workingDiffSide,
    onworkingdiffside,
    diffMode,
    diffResp,
    diffLoading,
    diffError,
    liveAmbiguous,
    filteredCount,
    hunkBusy,
    unfinished,
    lineStep,
    pending = $bindable<{ hunk: number; from: number; to: number } | null>(null),
    anchor = $bindable<DiffAnchor | null>(null),
    lineBudget = $bindable(1000),
    hunkCursor = $bindable(0),
    paneEl = $bindable<HTMLDivElement | null>(null),
    onretry,
    onloadfull,
    onstepfile,
    onstagehunk,
    onseparateundo,
    oncontext,
  }: Props = $props();

  let hlReady = $state(false);
  $effect(() => { void ensureHljs().then(() => (hlReady = true)); });

  const activeFileDiff = $derived(diffResp?.files[0] ?? null);
  const activeLang = $derived(hlReady && activeFileDiff ? langFromPath(activeFileDiff.path) : null);
  const shownDiff = $derived(activeFileDiff ? windowHunks(activeFileDiff.hunks, lineBudget, diffMode === 'split') : { shown: [], hidden: 0 });
  const canStageHunk = $derived(
    activeScope === 'working' && !!activeFileDiff?.fingerprint && (diffTarget === 'worktree' || diffTarget === 'staged'),
  );

  const notes = $derived(reviewNotes.for(threadId));
  const fileNotes = $derived(
    activeFileDiff
      ? notes.filter((n) => n.repoId === repo.id && n.target === (diffTarget ?? 'working') && n.path === activeFileDiff.path)
      : [],
  );
  const noteIdx = $derived(indexNotesByLine(fileNotes));
  const sheet = $derived(viewport.isPhone || viewport.isShort);

  let lastDiffScope = '';
  $effect(() => {
    const nextScope = `${threadId ?? ''}:${repo.id}:${diffTarget ?? ''}:${selectedPath ?? ''}`;
    if (nextScope !== lastDiffScope) {
      lastDiffScope = nextScope;
      pending = null;
    }
  });

  const pendingLines = $derived(
    pending && activeFileDiff && activeFileDiff.hunks[pending.hunk]
      ? activeFileDiff.hunks[pending.hunk].lines.slice(Math.min(pending.from, pending.to), Math.max(pending.from, pending.to) + 1)
      : [],
  );
  const computedAnchor = $derived<DiffAnchor | null>(
    activeFileDiff && pendingLines.length
      ? { repoId: repo.id, target: diffTarget ?? 'working', path: activeFileDiff.path, ...noteAnchor(pendingLines) }
      : null,
  );
  $effect(() => { anchor = computedAnchor; });
  const pendingWhere = $derived(computedAnchor ? `${computedAnchor.path} · ${noteWhere(computedAnchor)}` : '');
  const picked = (h: number, l: number): boolean => !!pending && pending.hunk === h && l >= Math.min(pending.from, pending.to) && l <= Math.max(pending.from, pending.to);
  const editorAt = (h: number, l: number): boolean => !!pending && !sheet && pending.hunk === h && l === Math.max(pending.from, pending.to);

  $effect(() => {
    const f = activeFileDiff;
    if (!f || !threadId || diffLoading) return;
    for (const n of fileNotes) if (!n.outdated && n.state !== 'resolved' && isOutdated(n, f)) reviewNotes.update(threadId, n.id, { outdated: true });
  });

  function stepHunk(delta: -1 | 1): void {
    const total = activeFileDiff?.hunks.length ?? 0;
    if (total === 0) return;
    hunkCursor = (hunkCursor + delta + total) % total;
    const idx = hunkCursor;
    if (idx >= shownDiff.shown.length) lineBudget = activeFileDiff!.hunks.slice(0, idx + 1).reduce((n, h) => n + h.lines.length, 0);
    void tick().then(() => {
      const h = paneEl?.querySelector<HTMLElement>(`[data-hunk-idx="${idx}"]`);
      if (h && paneEl) paneEl.scrollTop += h.getBoundingClientRect().top - paneEl.getBoundingClientRect().top;
    });
  }

  function lineClick(e: MouseEvent, hunk: number, line: number): void {
    pending = e.shiftKey && pending && pending.hunk === hunk ? { ...pending, to: line } : { hunk, from: line, to: line };
  }
  function saveNote(comment: string): void {
    if (!computedAnchor || !threadId) return;
    reviewNotes.add(threadId, { ...computedAnchor, comment });
    cancelNote();
  }
  function cancelNote(): void {
    if (computedAnchor) unfinished.remember(computedAnchor, '');
    pending = null;
  }
  function splitRowNotes(pair: { left: DiffLine | null; right: DiffLine | null }): ReviewNote[] {
    if (!pair.left && !pair.right) return [];
    if (!pair.left) return notesForLine(noteIdx, pair.right!);
    if (!pair.right || pair.left === pair.right) return notesForLine(noteIdx, pair.left);
    const leftNotes = notesForLine(noteIdx, pair.left);
    const rightNotes = notesForLine(noteIdx, pair.right);
    if (leftNotes.length === 0) return rightNotes;
    if (rightNotes.length === 0) return leftNotes;
    const seen = new Set(leftNotes.map((n) => n.id));
    return [...leftNotes, ...rightNotes.filter((n) => !seen.has(n.id))];
  }

  function addDiff(selection?: { hunk: number; line?: number }): void {
    if (activeFileDiff && threadId && !diffLoading) {
      oncontext?.(diffContext(repo, activeFileDiff, selection, diffTarget ?? 'working'), threadId);
    }
  }
  function addDiffRange(hunkIdx: number, start: number, end: number): void {
    if (!activeFileDiff || !threadId || diffLoading || !oncontext) return;
    const hunk = activeFileDiff.hunks[hunkIdx];
    if (!hunk) return;
    const slice = hunk.lines.slice(start, end + 1);
    if (slice.length === 0) return;
    const target = diffTarget ?? 'working';
    const rangeAnchor = noteAnchor(slice);
    const rangeTag = rangeAnchor.newLines || (rangeAnchor.oldLines ? `old ${rangeAnchor.oldLines}` : `${start + 1}–${end + 1}`);
    const body = [
      hunk.header,
      ...slice.map((l) => {
        const nums = [l.old_line != null ? `old ${l.old_line}` : '', l.new_line != null ? `new ${l.new_line}` : ''].filter(Boolean).join(', ');
        return `[${nums}] ${l.origin === 'add' ? '+' : l.origin === 'del' ? '-' : ' '}${l.content.replace(/\n$/, '')}`;
      }),
    ].join('\n');
    oncontext(
      {
        id: `diff:${repo.id}:${target}:${activeFileDiff.path}:${hunk.header}:range:${start}-${end}`,
        kind: 'diff',
        label: `${activeFileDiff.path}:${rangeTag}`,
        path: activeFileDiff.path,
        text: `${diffHeader(repo, activeFileDiff, target)}\n\n${body}`,
      },
      threadId,
    );
  }
  function plainLines(): void {
    if (pending) {
      const start = Math.min(pending.from, pending.to);
      const end = Math.max(pending.from, pending.to);
      if (start === end) addDiff({ hunk: pending.hunk, line: start });
      else addDiffRange(pending.hunk, start, end);
    }
    pending = null;
  }
</script>

{#snippet noteCard(n: ReviewNote)}
  <DiffNoteCard
    note={n} threadId={threadId!}
    onedit={(comment) => threadId && reviewNotes.update(threadId, n.id, { comment, state: 'draft', chip: undefined, editing: undefined })}
    onresolve={(r) => threadId && reviewNotes.update(threadId, n.id, { state: r ? 'resolved' : 'sent' })}
    ondelete={() => threadId && reviewNotes.remove(threadId, n.id)}
  />
{/snippet}

{#snippet noteEditor()}
  {#if computedAnchor}
    {#key computedAnchor}
      <DiffNoteEditor where={pendingWhere} initial={unfinished.text(computedAnchor)} onchange={(v) => computedAnchor && unfinished.remember(computedAnchor, v)}
        onsave={saveNote} oncancel={cancelNote} onplain={oncontext ? plainLines : undefined} />
    {/key}
  {/if}
{/snippet}

{#if pending && sheet && pendingWhere}
  <Modal title="Note for the agent" onclose={() => (pending = null)}>
    {@render noteEditor()}
  </Modal>
{/if}

<div class="tcd-pane" bind:this={paneEl}>
  <LoadState
    what="file diff"
    variant="compact"
    loading={diffLoading}
    error={diffError}
    empty={!activeFileDiff || activeFileDiff.hunks.length === 0}
    {onretry}
  >
    {#snippet emptyView()}
      {#if activeFileDiff?.too_large}
        <p class="tcd-empty">Too large to show.
          <button type="button" class="btn small" data-testid="diff-load-full" onclick={onloadfull}>Load full</button>
        </p>
      {:else if liveAmbiguous}
        <p class="tcd-empty">Choose one of the matching files above to view its diff.</p>
      {:else}
        <p class="tcd-empty">
          {filteredCount === 0 ? 'No matching files.' : activeFileDiff?.is_binary ? 'Binary file changed.' : 'No text changes in this file.'}
        </p>
      {/if}
    {/snippet}

    {#if activeFileDiff}
      <div class="tcd-bar">
        <button type="button" class="icon-btn" aria-label="Wrap lines" title="Wrap lines" aria-pressed={codeWrap.enabled} onclick={() => codeWrap.toggle()}><Icon name="wrap" size={14} /></button>
        {#if filteredCount > 1}
          <button type="button" class="icon-btn" aria-label="Previous file" title="Previous file" onclick={() => onstepfile(-1)}><Icon name="chevronLeft" size={12} /></button>
          <button type="button" class="icon-btn" aria-label="Next file" title="Next file" onclick={() => onstepfile(1)}><Icon name="chevronRight" size={12} /></button>
        {/if}
        {#if activeFileDiff.hunks.length > 1}
          <button type="button" class="icon-btn" aria-label="Previous hunk" title="Previous hunk" onclick={() => stepHunk(-1)}><Icon name="chevronUp" size={12} /></button>
          <button type="button" class="icon-btn" aria-label="Next hunk" title="Next hunk" onclick={() => stepHunk(1)}><Icon name="chevronDown" size={12} /></button>
        {/if}
        {#if selectedWorkingRow?.stageState === 'mixed'}
          <div class="segmented" role="group" aria-label="Working diff side" data-testid="changes-diff-side">
            <button type="button" class:active={workingDiffSide === 'worktree'} aria-pressed={workingDiffSide === 'worktree'} onkeydown={onTabKey} onclick={() => onworkingdiffside('worktree')}>Unstaged</button>
            <button type="button" class:active={workingDiffSide === 'staged'} aria-pressed={workingDiffSide === 'staged'} onkeydown={onTabKey} onclick={() => onworkingdiffside('staged')}>Staged</button>
            <button type="button" class:active={workingDiffSide === 'working'} aria-pressed={workingDiffSide === 'working'} onkeydown={onTabKey} onclick={() => onworkingdiffside('working')}>Combined</button>
          </div>
        {/if}
        {#if activeScope === 'working' && selectedWorkingRow && selectedWorkingRow.owners.length > 0 && !selectedWorkingRow.untracked && onseparateundo}
          <button
            type="button"
            class="btn small"
            data-testid="diff-separate-undo"
            title="Separate agent edits from concurrent human edits before undoing"
            onclick={onseparateundo}
          >
            <Icon name="undo" size={12} /> Undo agent edits…
          </button>
        {/if}
        {#if oncontext && threadId}
          <button type="button" class="btn small" data-testid="diff-file-context" onclick={() => addDiff()}>Add file diff to chat</button>
        {/if}
      </div>
      {#if selectedWorkingRow?.ambiguousReason}
        <div class="tcd-warn" data-testid="changes-file-ambiguity">
          <Icon name="warning" size={12} />
          <span>{selectedWorkingRow.ambiguousReason}</span>
        </div>
      {/if}
      <div class="tcd-hunks mono hljs" class:wrap={codeWrap.enabled} dir="ltr">
        {#each shownDiff.shown as { hunk, hIdx, lines, split } (hIdx)}
          <div class="tcd-hunk-head" data-hunk-idx={hIdx}>
            <span>{hunk.header}</span>
            <div class="tcd-hunk-actions">
              {#if canStageHunk}
                <button
                  type="button"
                  class="btn small ghost"
                  disabled={hunkBusy}
                  data-testid="diff-hunk-stage-{hIdx}"
                  onclick={() => onstagehunk(hIdx, hunk.header, diffTarget === 'worktree' ? 'stage' : 'unstage')}
                >
                  {diffTarget === 'worktree' ? 'Stage hunk' : 'Unstage hunk'}
                </button>
              {/if}
              {#if oncontext && threadId}
                <button type="button" class="btn small ghost" data-testid="diff-hunk-context-{hIdx}" onclick={() => addDiff({ hunk: hIdx })}>Add hunk to chat</button>
              {/if}
            </div>
          </div>
          {#if !split}
            {#each lines as ln, lIdx (lIdx)}
              <div class="tcd-line {ln.origin}" class:picked={picked(hIdx, lIdx)}>
                <span class="tcd-ln">{ln.old_line ?? ''}</span>
                {#if oncontext && threadId}
                  <button type="button" class="tcd-ln tcd-line-add" aria-label="Note on {activeFileDiff.path} {ln.origin === 'del' ? 'old' : 'new'} line {ln.new_line ?? ln.old_line}" title="Add a note (⇧-click another line for a range)" data-testid="diff-line-note" onclick={(e) => lineClick(e, hIdx, lIdx)}>{ln.new_line ?? ln.old_line ?? '+'}</button>
                {:else}<span class="tcd-ln">{ln.new_line ?? ''}</span>{/if}
                <span class="tcd-sig">{ln.origin === 'add' ? '+' : ln.origin === 'del' ? '-' : ' '}</span>
                <span class="tcd-code">{@html highlightLine(ln.content || ' ', activeLang)}</span>
              </div>
              {#each notesForLine(noteIdx, ln) as n (n.id)}{@render noteCard(n)}{/each}
              {#if editorAt(hIdx, lIdx)}{@render noteEditor()}{/if}
            {/each}
          {:else}
            {#each split as pair, pIdx (pIdx)}
              {@const endIdx = pair.right ? pair.rightIdx : pair.leftIdx}
              <div class="tcd-split-row" class:picked={(pair.leftIdx >= 0 && picked(hIdx, pair.leftIdx)) || (pair.rightIdx >= 0 && picked(hIdx, pair.rightIdx))}>
                <div class="tcd-half {pair.left?.origin ?? 'empty'}">
                  {#if oncontext && threadId && pair.left}
                    <button type="button" class="tcd-ln tcd-line-add" aria-label="Note on {activeFileDiff.path} old line {pair.left.old_line}" title="Add a note (⇧-click another line for a range)" onclick={(e) => lineClick(e, hIdx, pair.leftIdx)}>{pair.left.old_line ?? '+'}</button>
                  {:else}<span class="tcd-ln">{pair.left?.old_line ?? ''}</span>{/if}
                  <span class="tcd-code">{@html pair.left ? highlightLine(pair.left.content || ' ', activeLang) : ''}</span>
                </div>
                <div class="tcd-half {pair.right?.origin ?? 'empty'}">
                  {#if oncontext && threadId && pair.right}
                    <button type="button" class="tcd-ln tcd-line-add" aria-label="Note on {activeFileDiff.path} new line {pair.right.new_line}" title="Add a note (⇧-click another line for a range)" onclick={(e) => lineClick(e, hIdx, pair.rightIdx)}>{pair.right.new_line ?? '+'}</button>
                  {:else}<span class="tcd-ln">{pair.right?.new_line ?? ''}</span>{/if}
                  <span class="tcd-code">{@html pair.right ? highlightLine(pair.right.content || ' ', activeLang) : ''}</span>
                </div>
              </div>
              {#each splitRowNotes(pair) as n (n.id)}{@render noteCard(n)}{/each}
              {#if editorAt(hIdx, endIdx) || (pair.left && pair.right && editorAt(hIdx, pair.leftIdx))}{@render noteEditor()}{/if}
            {/each}
          {/if}
        {/each}
      </div>
      {#if shownDiff.hidden > 0}
        <p class="tcd-empty">
          <button type="button" class="btn small" data-testid="diff-show-more" onclick={() => (lineBudget += lineStep)}>Show {Math.min(lineStep, shownDiff.hidden)} more of {plural(shownDiff.hidden, 'hidden line')}</button>
        </p>
      {/if}
    {/if}
  </LoadState>
</div>

<style>
  .tcd-pane { flex: 1; min-inline-size: 0; min-block-size: 0; overflow: auto; background: var(--bg); }
  .tcd-bar { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 4px 8px; border-block-end: 1px solid var(--border); background: var(--surface); }
  .tcd-warn { display: flex; align-items: center; gap: var(--sp-2); padding: var(--sp-2) var(--sp-4); border-block-end: 1px solid var(--border); background: var(--warning-soft); color: var(--text); font-size: var(--fs-xs); }
  .tcd-empty { margin: 0; padding: 16px; font-size: var(--fs-xs); color: var(--text-dim); }
  .tcd-hunks { font-size: var(--fs-xs); line-height: 1.5; }
  .tcd-hunk-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 4px 8px; background: var(--surface-2); color: var(--text-dim); border-block: 1px solid var(--border); }
  .tcd-hunk-actions { display: inline-flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .tcd-line { display: flex; white-space: pre; min-inline-size: max-content; }
  .tcd-line.add, .tcd-half.add { background: var(--success-soft); }
  .tcd-line.del, .tcd-half.del { background: var(--danger-soft); }
  .tcd-line.picked, .tcd-split-row.picked { background: var(--accent-soft); }
  .tcd-ln { inline-size: 36px; padding-inline: 4px; text-align: end; color: var(--text-dim); user-select: none; flex-shrink: 0; }
  .tcd-line-add { border: 0; border-radius: 0; background: transparent; font: inherit; cursor: pointer; }
  .tcd-line-add:hover { color: var(--accent-text); background: var(--hover); }
  .tcd-sig { inline-size: 16px; text-align: center; color: var(--text-dim); user-select: none; flex-shrink: 0; }
  .tcd-code { padding-inline-end: 12px; }
  .wrap .tcd-line { min-inline-size: 0; }
  .wrap .tcd-code { min-inline-size: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .wrap .tcd-split-row { min-inline-size: 0; grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .tcd-split-row { display: grid; grid-template-columns: repeat(2, minmax(max-content, 1fr)); min-inline-size: max-content; border-block-end: 1px solid var(--separator); }
  .tcd-half { display: flex; white-space: pre; }
  .tcd-half + .tcd-half { border-inline-start: 1px solid var(--border); }
  @media (max-width: 640px) {
    .tcd-line-add { min-block-size: 36px; }
    .tcd-line, .tcd-half { align-items: center; }
  }
</style>
