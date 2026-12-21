<script lang="ts">
  import { formatDateTime, formatTime } from '../../lib/intlCache';
  import { onDestroy, onMount } from 'svelte';
  import { ApiError } from '../../lib/api/client';
  import type { Session } from '../../lib/api/types';
  import { workflowCheckpointPage } from '../../lib/api/workflows';
  import { copyWithToast } from '../../lib/clipboard';
  import { announceShown } from '../../lib/announce.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Tabs from '../../lib/components/Tabs.svelte';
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
  import { checkpoints, contested, restoreTextAt, type MatchCandidate } from './agentCheckpoint';
  import {
    inspectCheckpointFile,
    openCheckpointInIdeComparison,
    saveCheckpointAt,
    type CheckpointInspection,
    type Receipt,
  } from './agentCheckpointFiles';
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
  let inspection = $state.raw<CheckpointInspection>();
  let receipt = $state.raw<Receipt>();
  /** Explicit user-selected 1-based line when duplicate matches exist (never pre-selected). */
  let chosenLine = $state<number | null>(null);
  let compareView = $state<'recorded' | 'current'>('recorded');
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
  function matchesIdentity(r: Selected) {
    return !disposed && r.key === selection?.key && r.edit.time === selection.edit.time && r.edit.patch === selection.edit.patch &&
      r.chunk.line === selection.chunk.line && r.actor === auth.me?.id && !auth.isImpersonating &&
      r.workspace === ws.currentId && ws.myRole !== 'viewer' && auth.can('agents', 'edit');
  }
  function matchesForRestore(r: Selected) {
    return matchesIdentity(r) && !disputed;
  }
  function clear() {
    controller?.abort();
    active = inspection = receipt = undefined;
    chosenLine = null;
    compareView = 'recorded';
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
      while (!lookup.signal.aborted && matchesIdentity(r) && auth.can('workflows', 'view')) {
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
    if (saving || !matchesIdentity(r)) return;
    clear();
    active = r;
    key = r.key;
    const { signal } = controller = new AbortController();
    loading = true;
    try {
      const [value, ref] = await Promise.all([inspectCheckpointFile(r, signal), workflow(r, signal)]);
      if (!signal.aborted && matchesIdentity(r)) {
        inspection = value;
        related = ref;
        if (value.diagnosis.kind !== 'exact' || value.unsavedBuffer.unsaved) compareView = 'current';
      }
    } catch (e) {
      if (!signal.aborted) { error = problem(e); loading = false; controller?.abort(); }
    } finally {
      if (!signal.aborted) loading = false;
    }
  }
  function label(r: Selected, targetLine = r.chunk.line) {
    const parent = delegatedParentId(r.session);
    const lineNote = targetLine === r.chunk.line
      ? 'line ' + targetLine
      : `line ${targetLine} (moved from ${r.chunk.line})`;
    return [r.session.id, r.edit.turn, r.edit.tool, lineNote, parent && 'parent ' + parent,
      auth.can('workflows', 'view') && related].filter(Boolean).join(' · ');
  }

  /** Resolved target line + proposed content when direct restore is permitted. */
  const restoreTarget = $derived.by(() => {
    const r = selection;
    const value = inspection;
    if (!r || !value || disputed || value.unsavedBuffer.unsaved || !value.localHistoryEnabled) return null;
    const d = value.diagnosis;
    if (d.kind === 'exact') return { line: d.line, next: d.restored, moved: false };
    if (d.kind === 'moved') return { line: d.candidate.line, next: d.proposedRestored, moved: true };
    if (d.kind === 'duplicate' && chosenLine !== null) {
      try {
        return {
          line: chosenLine,
          next: restoreTextAt(value.file.content, r.chunk, chosenLine),
          moved: chosenLine !== r.chunk.line,
        };
      } catch {
        return null;
      }
    }
    return null;
  });

  const currentComparisonText = $derived.by(() => {
    const value = inspection;
    if (!value) return '';
    return value.unsavedBuffer.draftContent ?? value.file.content;
  });

  async function restore(r: Selected, value: CheckpointInspection, target: { line: number; next: string; moved: boolean }) {
    if (saving || !matchesForRestore(r) || value.unsavedBuffer.unsaved) return;
    saving = true;
    onbusy(true);
    try {
      const targetSpan = spanAt(target.line, r.chunk.after.length);
      const locationNote = target.moved
        ? `The recorded edit moved from line ${r.chunk.line} to line ${target.line}. Replace lines ${targetSpan} in ${r.path} with the recorded before text?`
        : `Replace lines ${targetSpan} in ${r.path} with the previewed text?`;
      if (!await confirmer.ask(
        `${locationNote} Otto will save recovery copies in Local History. Sent messages, pushes and workflow actions stay unchanged.`,
        { title: target.moved ? 'Restore moved edit?' : 'Restore selected edit?', confirmLabel: target.moved ? `Restore at line ${target.line}` : 'Restore lines', danger: true },
      )) return;
      receipt = await saveCheckpointAt(r, value.file, target.line, target.next, label(r, target.line), () => {
        if (!matchesForRestore(r)) throw new Error('The original session or checkpoint is no longer available.');
      });
    } catch (e) {
      inspection = undefined;
      chosenLine = null;
      error = problem(e);
    } finally {
      saving = false;
      onbusy(false);
    }
  }

  function openInIde(r: Selected, value: CheckpointInspection) {
    openCheckpointInIdeComparison({
      root: r.root,
      path: r.path,
      chunk: r.chunk,
      currentContent: currentComparisonText || value.file.content,
      diagnosis: value.diagnosis,
      chosenLine,
      onAfterNavigate: onclose,
    });
  }

  async function draft(r: Selected) {
    try {
      const bridge = await loadIdeRuntimeSessionPort();
      if (!matchesIdentity(r) || saving) return;
      bridge.threads.startNewThread({ workspaceId: r.workspace, cwd: r.root });
      onclose();
      router.go('threads');
    } catch (e) { toastError('Couldn’t open a thread draft', e); }
  }
  function span(r: Selected) {
    return spanAt(r.chunk.line, r.chunk.after.length);
  }
  function spanAt(start: number, length: number) {
    return length <= 1 ? String(start) : `${start}–${start + length - 1}`;
  }
  function deltaLabel(c: MatchCandidate): string {
    if (c.delta === 0) return 'Original line';
    return c.delta > 0 ? `+${c.delta} lines` : `${c.delta} lines`;
  }
</script>

<section aria-label="File checkpoints">
  <header>
    <button class="btn small" type="button" bind:this={back} disabled={saving} onclick={onback}>{target ? 'Back to summary' : 'Back to sessions'}</button>
    <strong>File checkpoints</strong>
  </header>
  <p>Recorded edits from loaded conversations in this workspace. Otto keeps unsaved IDE buffers untouched and never silently relocates an undo.</p>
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
    {#if !record || (active && !matchesIdentity(active))}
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
        <div class="cp-banner warn" use:announceShown={'Another edit may overlap; direct restore is disabled.'} data-testid="checkpoint-disputed">
          <Icon name="warning" size={14} />
          <span>Another edit was recorded that may overlap. Direct restore is disabled — compare the recorded edit against the current file in the IDE.</span>
        </div>
      {/if}
      {#if !inspection && !loading && !error}
        <div>
          <button type="button" class="btn primary" onclick={() => inspect(r)} data-testid="checkpoint-preview-btn">
            {disputed ? 'Inspect & compare' : 'Preview restore'}
          </button>
        </div>
      {/if}
      <LoadState what="checkpoint" variant="compact" {loading} {error} errorTitle="Restore unavailable" empty={!inspection} onretry={() => inspect(r)}>
        {#if inspection}
          {@const value = inspection}
          {@const diag = value.diagnosis}
          {@const canDirectRestore = !!restoreTarget && !receipt}
          {#if related && auth.can('workflows', 'view')}<p>{related}</p>{/if}

          {#if receipt}
            <strong>Restored lines {spanAt(restoreTarget?.line ?? r.chunk.line, r.chunk.after.length)}</strong>
            <p>Local History · Before {receipt.before} · After {receipt.after || 'label unavailable, check the saved file'}</p>
          {:else}
            {#if value.unsavedBuffer.unsaved}
              <div class="cp-banner warn" use:announceShown={{ text: 'This file has unsaved IDE changes. Direct restore is disabled.', assertive: true }} data-testid="checkpoint-unsaved-banner">
                <Icon name="warning" size={14} />
                <span>This file has unsaved changes in the IDE. Otto keeps unsaved buffers intact — open the IDE comparison to review and save before restoring.</span>
              </div>
            {/if}

            {#if !value.localHistoryEnabled && !value.unsavedBuffer.unsaved && !disputed}
              <div class="cp-banner info" role="note">
                <Icon name="clock" size={14} />
                <span>Local History is disabled in IDE settings. Enable Local History to restore directly, or open the IDE comparison to review manually.</span>
              </div>
            {/if}

            {#if diag.kind === 'moved'}
              <div class="cp-banner warn" use:announceShown={`Recorded edit moved from line ${diag.recordedLine} to line ${diag.candidate.line}.`} data-testid="checkpoint-moved-banner">
                <Icon name="warning" size={14} />
                <span>
                  Recorded edit moved from line {diag.recordedLine} to line {diag.candidate.line} ({deltaLabel(diag.candidate)}).
                  Review the comparison below or in the IDE — Otto never silently relocates an undo.
                </span>
              </div>
            {:else if diag.kind === 'duplicate'}
              <div class="cp-banner warn" use:announceShown={`Recorded text appears ${diag.candidates.length} times. Choose an occurrence manually.`} data-testid="checkpoint-duplicate-banner">
                <Icon name="warning" size={14} />
                <span>
                  The recorded text appears {diag.candidates.length} times in this file.
                  Choose the exact occurrence manually or compare in the IDE — Otto never guesses between duplicate matches.
                </span>
              </div>
              <fieldset class="cp-candidates" data-testid="checkpoint-duplicate-choices">
                <legend>Choose which occurrence to inspect or restore</legend>
                <div class="cp-candidate-list" role="radiogroup" aria-label="Matching occurrences">
                  {#each diag.candidates as c (c.line)}
                    {@const selected = chosenLine === c.line}
                    <label class="cp-candidate" class:selected>
                      <input
                        type="radio"
                        name="checkpoint-occurrence"
                        value={c.line}
                        checked={selected}
                        disabled={saving}
                        onchange={() => { chosenLine = c.line; }}
                      />
                      <span class="cp-candidate-body">
                        <span class="cp-candidate-head">
                          <strong>Lines {spanAt(c.line, r.chunk.after.length)}</strong>
                          <span class="cp-delta">{deltaLabel(c)}</span>
                        </span>
                        <pre class="cp-snippet">{[...c.contextBefore.map((l) => `  ${l}`), ...r.chunk.after.map((l) => `› ${l}`), ...c.contextAfter.map((l) => `  ${l}`)].join('\n')}</pre>
                      </span>
                    </label>
                  {/each}
                </div>
              </fieldset>
            {:else if diag.kind === 'missing'}
              <div class="cp-banner warn" use:announceShown={`Recorded lines ${span(r)} no longer match the current file.`} data-testid="checkpoint-missing-banner">
                <Icon name="warning" size={14} />
                <span>
                  The recorded lines (originally lines {span(r)}) no longer match the current file.
                  Compare the recorded before/after text against the current file in the IDE to recover manually.
                </span>
              </div>
            {:else if diag.kind === 'unsupported'}
              <div class="cp-banner warn" use:announceShown={diag.reason}>
                <Icon name="warning" size={14} />
                <span>{diag.reason}</span>
              </div>
            {/if}

            {#if diag.kind === 'exact' && !value.unsavedBuffer.unsaved && !disputed}
              <div class="pair">
                <div><strong>Current lines {span(r)}</strong><pre>{r.chunk.after.join('\n')}</pre></div>
                <div><strong>After restore</strong><pre>{r.chunk.before.join('\n')}</pre></div>
              </div>
            {:else}
              <div class="cp-compare" data-testid="checkpoint-comparison">
                <Tabs
                  label="Comparison view"
                  size="s"
                  idBase="cp-compare"
                  value={compareView}
                  onchange={(id) => (compareView = id)}
                  tabs={[
                    { id: 'recorded', label: 'Recorded before → after' },
                    { id: 'current', label: value.unsavedBuffer.draftContent !== null ? 'Unsaved IDE buffer vs recorded' : 'Current file vs recorded' },
                  ]}
                />
                {#if compareView === 'recorded'}
                  <div class="pair">
                    <div><strong>Recorded before (lines {span(r)})</strong><pre>{r.chunk.before.join('\n')}</pre></div>
                    <div><strong>Recorded after (agent edit)</strong><pre>{r.chunk.after.join('\n')}</pre></div>
                  </div>
                {:else}
                  <div class="cp-diff-wrap">
                    <div class="cp-diff-caption">
                      {#if restoreTarget}
                        Showing {value.unsavedBuffer.draftContent !== null ? 'unsaved IDE buffer' : 'current file'} → restored at line {restoreTarget.line}
                      {:else}
                        Showing recorded before text alongside {value.unsavedBuffer.draftContent !== null ? 'unsaved IDE buffer' : 'current file'}
                      {/if}
                    </div>
                    <DiffView
                      before={restoreTarget ? currentComparisonText : r.chunk.before.join('\n')}
                      after={restoreTarget ? restoreTarget.next : currentComparisonText}
                      mode="word"
                      contextLines={3}
                    />
                  </div>
                {/if}
              </div>
            {/if}

            <p>Other lines stay unchanged. Restoring cannot undo sent messages, pushes, deployments or workflow actions.</p>
          {/if}

          <footer>
            {#if !receipt}
              <button
                type="button"
                class="btn"
                class:primary={!canDirectRestore || diag.kind !== 'exact'}
                disabled={saving}
                onclick={() => openInIde(r, value)}
                data-testid="checkpoint-open-ide-compare"
              >Open comparison in IDE</button>

              {#if diag.kind === 'exact' && canDirectRestore && restoreTarget}
                <button type="button" class="btn primary" disabled={saving} onclick={() => restore(r, value, restoreTarget)}>
                  {saving ? 'Checking…' : 'Restore selected edit…'}
                </button>
              {:else if diag.kind === 'moved' && canDirectRestore && restoreTarget}
                <button type="button" class="btn" disabled={saving} onclick={() => restore(r, value, restoreTarget)} data-testid="checkpoint-restore-moved">
                  {saving ? 'Checking…' : `Restore at moved line ${restoreTarget.line}…`}
                </button>
              {:else if diag.kind === 'duplicate' && !disputed && !value.unsavedBuffer.unsaved && value.localHistoryEnabled}
                <button
                  type="button"
                  class="btn"
                  disabled={saving || !restoreTarget}
                  onclick={() => restoreTarget && restore(r, value, restoreTarget)}
                  data-testid="checkpoint-restore-duplicate"
                >
                  {saving ? 'Checking…' : restoreTarget ? `Restore at line ${restoreTarget.line}…` : 'Choose an occurrence first'}
                </button>
              {/if}
            {/if}
            <button type="button" class="btn small" disabled={saving} onclick={() => copyWithToast([r.path, label(r, restoreTarget?.line ?? r.chunk.line), value.file.sha256, receipt?.before, receipt?.after, receipt?.sha].filter(Boolean).join('\n'), 'Checkpoint reference')}>Copy reference</button>
            <button type="button" class="btn small" disabled={saving} onclick={() => draft(r)}>New thread draft…</button>
          </footer>
        {/if}
      </LoadState>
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
  .cp-banner {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    font-size: var(--fs-s);
    color: var(--text);
  }
  .cp-banner.warn { background: var(--warning-soft); }
  .cp-banner.warn :global(svg) { color: var(--warning); flex-shrink: 0; margin-block-start: 2px; }
  .cp-banner.info { background: var(--surface-2); }
  .cp-banner.info :global(svg) { color: var(--text-dim); flex-shrink: 0; margin-block-start: 2px; }
  .cp-candidates {
    margin: 0;
    padding: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .cp-candidates legend {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding-inline: var(--sp-1);
  }
  .cp-candidate-list {
    display: grid;
    gap: var(--sp-2);
    margin-block-start: var(--sp-1);
  }
  .cp-candidate {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-2);
    padding: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    cursor: pointer;
  }
  .cp-candidate.selected {
    border-color: var(--accent-text);
    background: var(--accent-soft);
  }
  .cp-candidate input {
    margin-block-start: var(--sp-1);
    flex: none;
  }
  .cp-candidate-body {
    flex: 1 1 auto;
    min-inline-size: 0;
    display: grid;
    gap: var(--sp-1);
  }
  .cp-candidate-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .cp-delta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .cp-snippet {
    margin: 0;
    max-block-size: 14vh;
    overflow: auto;
    padding: var(--sp-1) var(--sp-2);
    background: var(--hover);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
  }
  .cp-compare {
    display: grid;
    gap: var(--sp-2);
  }
  .cp-diff-wrap {
    display: grid;
    gap: var(--sp-1);
    max-block-size: 32vh;
    overflow: auto;
  }
  .cp-diff-caption {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .pair > div { min-inline-size: 0; }
  .pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr)); gap: var(--sp-2); }
  pre { margin-block: var(--sp-2); max-block-size: 20vh; overflow: auto; background: var(--hover); color: var(--text); padding: var(--sp-2); white-space: pre-wrap; user-select: text; }
  .pair > div:first-child pre { border-inline-start: 3px solid var(--warning); }
  .pair > div:last-child pre { border-inline-start: 3px solid var(--success); }
  footer { margin-block-start: var(--sp-3); }
</style>
