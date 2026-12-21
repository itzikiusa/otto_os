<script lang="ts">
  // Interactive 3-way selective undo sheet for Threads (OT-03.03).
  // Separates an agent's changes from concurrent human edits — even when
  // interleaved inside one hunk — lets the operator undo clean agent portions
  // with one click, and asks explicitly about every ambiguous line/block.
  import { announce } from '../../lib/announce.svelte';
  import { api, ApiError, isAbortError } from '../../lib/api/client';
  import type { IdeFileReadResp, IdeFileWriteResp, IdeGitBaseResp, Repo } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { radioKey } from '../../lib/radioKey';
  import { onTabKey } from '../../lib/tabKeys';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import {
    analyzeAgentUndo,
    applyCleanAgentUndo,
    applyResolvedUndo,
    buildResultingHunkPreview,
    type ConflictResolution,
    type ConflictResolutionKind,
    type ProvenanceSegment,
  } from './agentUndoSeparator';
  import {
    normalizeRepoRelativePath,
    type AgentEditRecord,
    type AgentEditSource,
  } from './changesOwnership';

  interface Props {
    repo: Repo;
    filePath: string;
    agentSources: readonly AgentEditSource[];
    onclose: () => void;
    onapplied: () => void;
  }
  let { repo, filePath, agentSources, onclose, onapplied }: Props = $props();

  let loading = $state(true);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let retry = $state(0);
  let diskFile = $state.raw<IdeFileReadResp | null>(null);
  let baseText = $state<string | null>(null);
  let viewMode = $state<'review' | 'preview'>('review');
  let excludedCleanIds = $state.raw<Record<string, true>>({});
  let resolutions = $state.raw<Record<string, ConflictResolution>>({});

  const fullPath = $derived(`${repo.path.replace(/\/+$/, '')}/${filePath}`);

  const matchingEdits = $derived.by(() => {
    const currentEdits: AgentEditRecord[] = [];
    const otherEdits: AgentEditRecord[] = [];
    const ownerTitles: string[] = [];
    for (const src of agentSources) {
      let matched = false;
      for (const edit of src.edits) {
        const rel = normalizeRepoRelativePath(edit.filePath, src.cwd, repo.path);
        if (rel !== filePath) continue;
        matched = true;
        if (src.isCurrentThread) currentEdits.push(edit);
        else otherEdits.push(edit);
      }
      if (matched) ownerTitles.push(src.isCurrentThread ? `${src.title} (this thread)` : src.title);
    }
    return {
      edits: currentEdits.length > 0 ? currentEdits : otherEdits,
      ownerTitles,
    };
  });

  $effect(() => {
    const path = fullPath;
    const root = repo.path;
    const workspaceId = repo.workspace_id;
    void retry;
    const ctl = new AbortController();
    loading = true;
    error = null;
    const q = new URLSearchParams({ kind: 'local', workspace_id: workspaceId, root, path });
    void Promise.all([
      api.get<IdeFileReadResp>(`/ide/fs/file?${q}`, ctl.signal),
      api.get<IdeGitBaseResp>(`/ide/fs/git-base?${q}`, ctl.signal),
    ])
      .then(([file, base]) => {
        if (ctl.signal.aborted) return;
        if (file.binary || file.truncated || file.read_only) {
          error = 'Selective undo requires a complete, writable local text file.';
          diskFile = null;
          baseText = null;
          return;
        }
        diskFile = file;
        baseText = base.head_exists ? (base.content ?? '') : '';
        excludedCleanIds = {};
        resolutions = {};
      })
      .catch((e) => {
        if (!ctl.signal.aborted && !isAbortError(e)) error = loadErrorText(e);
      })
      .finally(() => {
        if (!ctl.signal.aborted) loading = false;
      });
    return () => ctl.abort();
  });

  const plan = $derived.by(() => {
    if (!diskFile || baseText === null) return null;
    return analyzeAgentUndo({
      filePath,
      baseText,
      currentText: diskFile.content,
      agentEdits: matchingEdits.edits,
    });
  });

  const cleanIdsToRevert = $derived.by(() => {
    if (!plan) return new Set<string>();
    const set = new Set<string>();
    for (const seg of plan.segments) {
      if (seg.provenance === 'clean_agent' && !excludedCleanIds[seg.id]) set.add(seg.id);
    }
    return set;
  });

  const selectedCleanCount = $derived(cleanIdsToRevert.size);
  const resolvedPreview = $derived(
    plan ? applyResolvedUndo(plan, resolutions, { revertCleanIds: cleanIdsToRevert }) : null,
  );
  const unresolvedCount = $derived(resolvedPreview?.unresolvedConflictIds.length ?? 0);
  const canUndoCleanOnly = $derived(
    !saving && !!plan && selectedCleanCount > 0,
  );
  const canApplyResolved = $derived(
    !saving &&
    !!plan &&
    !!resolvedPreview &&
    unresolvedCount === 0 &&
    resolvedPreview.text !== plan.currentText,
  );

  function toggleCleanSegment(id: string): void {
    if (excludedCleanIds[id]) {
      const { [id]: _removed, ...rest } = excludedCleanIds;
      excludedCleanIds = rest;
    } else {
      excludedCleanIds = { ...excludedCleanIds, [id]: true };
    }
  }

  function pickResolution(seg: ProvenanceSegment, kind: ConflictResolutionKind): void {
    const prev = resolutions[seg.id];
    const customText =
      kind === 'custom'
        ? (prev?.customText ?? seg.currentLines.join('\n'))
        : prev?.customText;
    resolutions = {
      ...resolutions,
      [seg.id]: { kind, ...(customText !== undefined ? { customText } : {}) },
    };
  }

  function updateCustomText(segId: string, text: string): void {
    resolutions = {
      ...resolutions,
      [segId]: { kind: 'custom', customText: text },
    };
  }

  async function writeResult(nextText: string, toastTitle: string, toastBody: string, keepOpen: boolean): Promise<void> {
    if (!diskFile || saving) return;
    saving = true;
    try {
      await api.put<IdeFileWriteResp>('/ide/fs/file', {
        target: { kind: 'local', root: repo.path, workspace_id: repo.workspace_id },
        path: fullPath,
        content: nextText,
        expected_sha256: diskFile.sha256,
        create_dirs: false,
      });
      toasts.info(toastTitle, toastBody);
      announce(`${toastTitle}. ${toastBody}`);
      onapplied();
      if (keepOpen) retry++;
      else onclose();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        toasts.warn('File changed on disk', 'Reloaded the latest file before applying selective undo.');
        retry++;
      } else {
        toastError('Couldn’t apply selective undo', e);
      }
    } finally {
      saving = false;
    }
  }

  async function runCleanUndo(): Promise<void> {
    if (!plan || !canUndoCleanOnly || cleanIdsToRevert.size === 0) return;
    const res = applyCleanAgentUndo(plan, { revertCleanIds: cleanIdsToRevert });
    const remaining = res.pendingConflictIds.length;
    const body = remaining > 0
      ? `Reverted ${plural(res.revertedCleanBlocks, 'clean agent block')}; ${plural(remaining, 'ambiguous block')} kept for your choice.`
      : `Reverted ${plural(res.revertedCleanBlocks, 'clean agent block')} and preserved ${plural(res.preservedHumanBlocks, 'human edit')}.`;
    await writeResult(res.text, 'Undid clean agent portions', body, remaining > 0);
  }

  async function runApplyResolved(): Promise<void> {
    if (!plan || !resolvedPreview || !canApplyResolved) return;
    const body = `Applied ${plural(resolvedPreview.revertedCleanBlocks, 'clean revert')} and ${plural(resolvedPreview.resolvedConflictCount, 'conflict choice')}; preserved ${plural(resolvedPreview.preservedHumanBlocks, 'human edit')}.`;
    await writeResult(resolvedPreview.text, 'Applied selective undo', body, false);
  }

  const CHOICES: ReadonlyArray<{ kind: ConflictResolutionKind; label: string }> = [
    { kind: 'keep_human', label: 'Keep mine' },
    { kind: 'revert_to_base', label: 'Revert to base' },
    { kind: 'keep_agent', label: 'Keep agent' },
    { kind: 'custom', label: 'Custom' },
  ];
</script>

<Modal
  title="Separate agent undo · {filePath}"
  width={760}
  dismissable={!saving}
  {onclose}
>
  <div class="aum-body" data-testid="agent-undo-modal">
    <LoadState what="file provenance" variant="panel" {loading} {error} empty={!plan} onretry={() => retry++}>
      {#if plan}
        <div class="aum-summary" data-testid="agent-undo-summary">
          <div class="aum-badges">
            <Badge
              tone={plan.counts.cleanAgentBlocks > 0 ? 'info' : 'neutral'}
              label={`${plural(plan.counts.cleanAgentBlocks, 'clean agent block')} (${plural(plan.counts.cleanAgentLines, 'line')})`}
              title="Modified only by the agent — safe to revert automatically"
            />
            <Badge
              tone="ok"
              label={`${plural(plan.counts.cleanHumanBlocks, 'human block')} preserved`}
              title="Modified only by you — always kept untouched"
            />
            <Badge
              tone={plan.counts.ambiguousBlocks > 0 ? 'warn' : 'ok'}
              label={plan.counts.ambiguousBlocks > 0
                ? `${plural(plan.counts.ambiguousBlocks, 'ambiguous block')} need choice`
                : 'No ambiguous conflicts'}
              title="Touched by both the agent and you — never silently overwritten"
            />
          </div>
          <div class="segmented" role="group" aria-label="Selective undo view">
            <button
              type="button"
              class:active={viewMode === 'review'}
              aria-pressed={viewMode === 'review'}
              onkeydown={onTabKey}
              onclick={() => (viewMode = 'review')}
            >Review</button>
            <button
              type="button"
              class:active={viewMode === 'preview'}
              aria-pressed={viewMode === 'preview'}
              onkeydown={onTabKey}
              onclick={() => (viewMode = 'preview')}
            >Result preview</button>
          </div>
        </div>

        {#if matchingEdits.ownerTitles.length > 0}
          <p class="aum-owners">
            Agent edits tracked from {matchingEdits.ownerTitles.join(', ')}.
          </p>
        {/if}

        {#if plan.partialReconstruction && plan.reconstructionNotes.length > 0}
          <div class="aum-note" data-testid="agent-undo-partial-note">
            <Icon name="warning" size={13} />
            <span>{plan.reconstructionNotes[0]}</span>
          </div>
        {/if}

        {#if plan.hunks.length === 0}
          <EmptyState
            variant="panel"
            icon="check"
            title="Nothing to separate"
            body="No remaining agent edits were detected against the base file."
          />
        {:else if viewMode === 'review'}
          <div class="aum-hunks">
            {#each plan.hunks as hunk (hunk.index)}
              <section class="aum-hunk" data-testid="agent-undo-hunk-{hunk.index}">
                <header class="aum-hunk-head">
                  <span class="mono" dir="ltr">Hunk #{hunk.index + 1} · line {hunk.currentStartLine}</span>
                  <div class="aum-hunk-tags">
                    {#if hunk.hasCleanAgent && (hunk.hasCleanHuman || hunk.hasAmbiguous)}
                      <Badge tone="warn" variant="outline" label="Interleaved hunk" />
                    {/if}
                    {#if hunk.hasCleanAgent}<Badge tone="info" variant="outline" label="Agent" />{/if}
                    {#if hunk.hasCleanHuman}<Badge tone="ok" variant="outline" label="Human" />{/if}
                    {#if hunk.hasAmbiguous}<Badge tone="warn" label="Ask" />{/if}
                  </div>
                </header>

                <div class="aum-segs">
                  {#each hunk.segments as seg (seg.id)}
                    {#if seg.provenance === 'unchanged'}
                      <pre class="aum-ctx mono" dir="ltr">{seg.currentLines.join('\n')}</pre>
                    {:else if seg.provenance === 'clean_agent'}
                      {@const included = !excludedCleanIds[seg.id]}
                      <div class="aum-seg aum-seg-agent" data-testid="undo-seg-{seg.id}" data-provenance="clean_agent">
                        <div class="aum-seg-head">
                          <label class="aum-check-lbl">
                            <input
                              type="checkbox"
                              checked={included}
                              aria-label="Revert clean agent block at line {seg.currentStartLine}"
                              onchange={() => toggleCleanSegment(seg.id)}
                            />
                            <Badge tone="info" label="Clean agent" />
                            <span class="aum-seg-reason">{seg.reason}</span>
                          </label>
                        </div>
                        <div class="aum-diff mono" dir="ltr">
                          {#each seg.currentLines as line, li (li)}
                            <div class="aum-line del"><span>-</span><span>{line || ' '}</span></div>
                          {/each}
                          {#each seg.baseLines as line, li (li)}
                            <div class="aum-line add"><span>+</span><span>{line || ' '}</span></div>
                          {/each}
                        </div>
                      </div>
                    {:else if seg.provenance === 'clean_human'}
                      <div class="aum-seg aum-seg-human" data-testid="undo-seg-{seg.id}" data-provenance="clean_human">
                        <div class="aum-seg-head">
                          <Badge tone="ok" label="Your edit · preserved" />
                          <span class="aum-seg-reason">{seg.reason}</span>
                        </div>
                        <pre class="aum-code mono" dir="ltr">{seg.currentLines.join('\n') || '(removed by you)'}</pre>
                      </div>
                    {:else}
                      {@const chosen = resolutions[seg.id]?.kind ?? null}
                      <div class="aum-seg aum-seg-conflict" data-testid="undo-seg-{seg.id}" data-provenance="ambiguous_conflict">
                        <div class="aum-seg-head">
                          <Badge tone="warn" label="Ambiguous · choose" />
                          <span class="aum-seg-reason">{seg.reason}</span>
                        </div>

                        <div class="aum-compare">
                          <div class="aum-col">
                            <span class="aum-col-title">Base</span>
                            <pre class="aum-code mono" dir="ltr">{seg.baseLines.join('\n') || '(empty)'}</pre>
                          </div>
                          <div class="aum-col">
                            <span class="aum-col-title">Agent</span>
                            <pre class="aum-code mono" dir="ltr">{seg.agentLines.join('\n') || '(removed)'}</pre>
                          </div>
                          <div class="aum-col">
                            <span class="aum-col-title">Yours (current)</span>
                            <pre class="aum-code mono" dir="ltr">{seg.currentLines.join('\n') || '(removed)'}</pre>
                          </div>
                        </div>

                        <div
                          class="aum-choices"
                          role="radiogroup"
                          aria-label="Resolution for ambiguous lines at line {seg.currentStartLine}"
                          data-testid="undo-conflict-choices-{seg.id}"
                        >
                          {#each CHOICES as choice, ci (choice.kind)}
                            {@const active = chosen === choice.kind}
                            <button
                              type="button"
                              role="radio"
                              aria-checked={active}
                              tabindex={active || (!chosen && ci === 0) ? 0 : -1}
                              class="aum-choice-btn"
                              class:active
                              onkeydown={radioKey}
                              onclick={() => pickResolution(seg, choice.kind)}
                            >
                              {choice.label}
                            </button>
                          {/each}
                        </div>

                        {#if chosen === 'custom'}
                          <textarea
                            class="input aum-custom mono"
                            rows="3"
                            dir="ltr"
                            aria-label="Custom lines for conflict at line {seg.currentStartLine}"
                            value={resolutions[seg.id]?.customText ?? seg.currentLines.join('\n')}
                            oninput={(e) => updateCustomText(seg.id, (e.currentTarget as HTMLTextAreaElement).value)}
                          ></textarea>
                        {/if}
                      </div>
                    {/if}
                  {/each}
                </div>
              </section>
            {/each}
          </div>
        {:else}
          <div class="aum-hunks" data-testid="agent-undo-preview">
            {#each plan.hunks as hunk (hunk.index)}
              {@const lines = buildResultingHunkPreview(hunk, resolutions, { revertCleanIds: cleanIdsToRevert })}
              <section class="aum-hunk">
                <header class="aum-hunk-head">
                  <span class="mono" dir="ltr">Result preview · Hunk #{hunk.index + 1}</span>
                </header>
                <div class="aum-diff mono" dir="ltr">
                  {#each lines as ln, idx (idx)}
                    <div class="aum-line" class:del={ln.kind === 'removed'} class:add={ln.kind === 'reverted' || ln.kind === 'resolved'} class:human={ln.kind === 'kept_human'}>
                      <span class="aum-ln">{ln.lineNumber ?? ''}</span>
                      <span>{ln.kind === 'removed' ? '-' : ln.kind === 'reverted' || ln.kind === 'resolved' ? '+' : ' '}</span>
                      <span>{ln.text || ' '}</span>
                    </div>
                  {/each}
                </div>
              </section>
            {/each}
          </div>
        {/if}
      {/if}
    </LoadState>
  </div>

  {#snippet footer()}
    {#if plan && plan.counts.cleanAgentBlocks > 0}
      <button
        type="button"
        class="btn aum-clean-btn"
        disabled={!canUndoCleanOnly}
        data-testid="agent-undo-clean-btn"
        title={selectedCleanCount === 0
          ? 'Select at least one clean agent block to revert'
          : 'Revert only selected clean agent portions while preserving your edits and leaving ambiguous lines untouched'}
        onclick={() => void runCleanUndo()}
      >
        <Icon name="undo" size={12} />
        {saving ? 'Applying…' : `Undo clean portions (${selectedCleanCount})`}
      </button>
    {/if}
    <button type="button" class="btn ghost" disabled={saving} onclick={onclose}>Cancel</button>
    <button
      type="button"
      class="btn primary"
      disabled={!canApplyResolved}
      data-testid="agent-undo-apply-btn"
      title={unresolvedCount > 0 ? `Choose a resolution for ${plural(unresolvedCount, 'ambiguous block')} first` : 'Write the resolved selective undo to disk'}
      onclick={() => void runApplyResolved()}
    >
      <Icon name="check" size={12} />
      {unresolvedCount > 0 ? `Resolve ${unresolvedCount} to apply` : 'Apply resolved undo'}
    </button>
  {/snippet}
</Modal>

<style>
  .aum-body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    max-block-size: min(70vh, 580px);
    overflow-y: auto;
    padding-inline-end: var(--sp-1);
  }
  .aum-summary {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .aum-badges {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .aum-owners {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .aum-note {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .aum-hunks {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .aum-hunk {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    overflow: hidden;
  }
  .aum-hunk-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .aum-hunk-tags {
    display: inline-flex;
    flex-wrap: wrap;
    gap: var(--sp-1);
  }
  .aum-segs {
    display: flex;
    flex-direction: column;
  }
  .aum-ctx {
    margin: 0;
    padding: var(--sp-2) var(--sp-4);
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--text-dim);
    background: var(--bg);
    overflow-x: auto;
  }
  .aum-seg {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3) var(--sp-4);
    border-block-start: 1px solid var(--border);
    background: var(--surface);
  }
  .aum-seg-agent {
    border-inline-start: 3px solid var(--info);
  }
  .aum-seg-human {
    border-inline-start: 3px solid var(--success);
  }
  .aum-seg-conflict {
    border-inline-start: 3px solid var(--warning);
    background: var(--warning-soft);
  }
  .aum-seg-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .aum-check-lbl {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    cursor: pointer;
  }
  .aum-seg-reason {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .aum-diff {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-xs);
    line-height: 1.45;
    overflow-x: auto;
  }
  .aum-line {
    display: flex;
    gap: var(--sp-2);
    padding-inline: var(--sp-3);
    white-space: pre;
  }
  .aum-line.del {
    background: var(--danger-soft);
  }
  .aum-line.add {
    background: var(--success-soft);
  }
  .aum-line.human {
    background: var(--info-soft);
  }
  .aum-ln {
    inline-size: 32px;
    text-align: end;
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .aum-code {
    margin: 0;
    padding: var(--sp-2) var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    font-size: var(--fs-xs);
    line-height: 1.45;
    overflow-x: auto;
    white-space: pre;
  }
  .aum-compare {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--sp-2);
  }
  @media (max-width: 640px) {
    .aum-compare {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .aum-col {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
  }
  .aum-col-title {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .aum-choices {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .aum-choice-btn {
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
  }
  .aum-choice-btn:hover {
    background: var(--hover);
  }
  .aum-choice-btn.active {
    border-color: var(--accent-line-strong);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .aum-custom {
    inline-size: 100%;
    font-size: var(--fs-xs);
    resize: vertical;
  }
  .aum-clean-btn {
    margin-inline-end: auto;
  }
</style>
