<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  // Workspace-wide Rename Symbol Modal (`⇧F6`), and the same preview for a language
  // server's multi-file / multi-step edit (create, edit, rename) before it applies.
  import { announceShown } from '../../../lib/announce.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { plural } from '../../../lib/plural';
  import { ide } from '../ideStore.svelte';
  import { ideEditPreview, type IdePreviewOperation } from '../shell/ideEditPreview.svelte';
  import type {
    RefactorUndoConflictResolution,
    RefactorUndoPlan,
    RefactorUndoPlanItem,
  } from '../shell/ideRefactorUndo';
  import type { FileDiffPreview } from '../shell/ideTextEdits';

  const RENAME_COMPACT_LINES = 4;

  let renameMode = $state<'preview' | 'apply' | null>(null);
  let expandedDiffs = $state<Record<string, boolean>>({});
  let expandedRenameFiles = $state<Record<string, boolean>>({});
  let undoResolutions = $state<Record<string, RefactorUndoConflictResolution>>({});
  let undoDiffView = $state<Record<string, 'external' | 'revert'>>({});

  // Rename applies only a preview the user has seen, for the name now in the box.
  const previewed = $derived(
    ide.renameState.edits.length > 0 && ide.renameState.previewedName === ide.renameState.newName.trim(),
  );

  $effect(() => {
    const cur = ideEditPreview.current;
    expandedDiffs = {};
    undoDiffView = {};
    undoResolutions = cur?.undo ? defaultUndoResolutions(cur.undo.plan) : {};
  });

  $effect(() => {
    void ide.renameState.edits;
    expandedRenameFiles = {};
  });

  function toggleDiff(id: string): void {
    expandedDiffs = { ...expandedDiffs, [id]: !expandedDiffs[id] };
  }

  function toggleRenameFile(path: string): void {
    expandedRenameFiles = { ...expandedRenameFiles, [path]: !expandedRenameFiles[path] };
  }

  function hiddenDiffSummary(diff: FileDiffPreview): string {
    if (diff.hiddenRegionCount > 0 && diff.hiddenLineCount > 0) {
      return `+${plural(diff.hiddenRegionCount, 'more changed region')} hidden (${plural(diff.hiddenLineCount, 'line')})`;
    }
    if (diff.hiddenRegionCount > 0) {
      return `+${plural(diff.hiddenRegionCount, 'more changed region')} hidden`;
    }
    return `+${plural(diff.hiddenLineCount, 'more changed line')} hidden`;
  }

  function previewOperationsOf(preview: NonNullable<typeof ideEditPreview.current>): IdePreviewOperation[] {
    if (preview.operations && preview.operations.length > 0) return preview.operations;
    return preview.files.map((edit, idx): IdePreviewOperation => ({
      id: `file-${idx}-${edit.path}`,
      step: idx + 1,
      kind: 'edit',
      path: edit.path,
      occurrences: edit.occurrences,
      preview_lines: edit.preview_lines,
      diff: edit.diff ?? {
        regions: edit.preview_lines.length
          ? [{
              oldStart: edit.preview_lines[0].line,
              oldCount: edit.preview_lines.filter((l) => l.before).length,
              newStart: edit.preview_lines[0].line,
              newCount: edit.preview_lines.filter((l) => l.after || !l.before).length,
              startLine: edit.preview_lines[0].line,
              endLine: edit.preview_lines[edit.preview_lines.length - 1].line,
              changedCount: edit.preview_lines.length,
              lines: edit.preview_lines.flatMap((pl): Array<{ kind: 'context' | 'remove' | 'add'; oldLine?: number; newLine?: number; text: string }> => {
                if (pl.before === pl.after) return [{ kind: 'context', oldLine: pl.line, newLine: pl.line, text: pl.before }];
                const out: Array<{ kind: 'context' | 'remove' | 'add'; oldLine?: number; newLine?: number; text: string }> = [];
                if (pl.before) out.push({ kind: 'remove', oldLine: pl.line, text: pl.before });
                if (pl.after || !pl.before) out.push({ kind: 'add', newLine: pl.line, text: pl.after });
                return out;
              }),
            }]
          : [],
        previewRegions: [],
        hiddenRegionCount: 0,
        hiddenLineCount: 0,
        truncated: false,
      },
    })).map((op) => (op.kind === 'edit' && op.diff.previewRegions.length === 0 && op.diff.regions.length > 0
      ? { ...op, diff: { ...op.diff, previewRegions: op.diff.regions } }
      : op));
  }

  function touchedFileCount(ops: readonly IdePreviewOperation[]): number {
    const paths = new Set<string>();
    for (let i = 0; i < ops.length; i++) {
      const op = ops[i];
      if (op.kind === 'rename') { paths.add(op.oldPath); paths.add(op.newPath); }
      else paths.add(op.path);
    }
    return paths.size;
  }

  function defaultUndoResolutions(plan: RefactorUndoPlan): Record<string, RefactorUndoConflictResolution> {
    const next: Record<string, RefactorUndoConflictResolution> = {};
    for (let i = 0; i < plan.items.length; i++) {
      const item = plan.items[i];
      if (item.classification === 'external_edit_conflict') {
        next[item.path] = item.defaultResolution ?? 'keep_external';
      }
    }
    return next;
  }

  function setUndoResolution(path: string, resolution: RefactorUndoConflictResolution): void {
    undoResolutions = { ...undoResolutions, [path]: resolution };
  }

  function setUndoDiffView(id: string, mode: 'external' | 'revert'): void {
    undoDiffView = { ...undoDiffView, [id]: mode };
  }

  function undoActionCounts(
    plan: RefactorUndoPlan,
    resolutions: Record<string, RefactorUndoConflictResolution>,
  ): { applyCount: number; revertCount: number; removeCount: number; keepCount: number; forceCount: number; alreadyRevertedCount: number } {
    let revertCount = 0;
    let removeCount = 0;
    let keepCount = 0;
    let forceCount = 0;
    let alreadyRevertedCount = 0;
    for (let i = 0; i < plan.items.length; i++) {
      const item = plan.items[i];
      if (item.classification === 'already_reverted') {
        alreadyRevertedCount += 1;
      } else if (item.classification === 'clean_revert') {
        revertCount += 1;
      } else if (item.classification === 'created_file_revert') {
        removeCount += 1;
      } else {
        const choice = resolutions[item.path] ?? item.defaultResolution ?? 'keep_external';
        if (choice === 'force_revert' && item.conflictReason !== 'uneditable') {
          forceCount += 1;
          if (item.entry.kind === 'created') removeCount += 1;
          else revertCount += 1;
        } else {
          keepCount += 1;
        }
      }
    }
    return { applyCount: revertCount + removeCount, revertCount, removeCount, keepCount, forceCount, alreadyRevertedCount };
  }

  function undoConfirmLabel(
    plan: RefactorUndoPlan,
    resolutions: Record<string, RefactorUndoConflictResolution>,
  ): string {
    const c = undoActionCounts(plan, resolutions);
    if (c.applyCount === 0) return 'Nothing to undo';
    if (c.keepCount > 0) return `Undo ${plural(c.applyCount, 'file')} (keep ${c.keepCount} edited)`;
    if (c.forceCount > 0) return `Undo ${plural(c.applyCount, 'file')} (overwrite ${c.forceCount})`;
    return `Undo ${plural(c.applyCount, 'file')}`;
  }

  function undoBadgeMeta(
    item: RefactorUndoPlanItem,
    resolutions: Record<string, RefactorUndoConflictResolution>,
  ): { label: string; kindClass: string } {
    if (item.classification === 'created_file_revert') return { label: 'Remove created', kindClass: 'op-remove' };
    if (item.classification === 'already_reverted') return { label: 'Already reverted', kindClass: 'op-noop' };
    if (item.classification === 'clean_revert') {
      if (item.entry.kind === 'renamed') return { label: 'Revert rename', kindClass: 'op-rename' };
      return { label: item.location === 'tab' ? 'Revert tab' : 'Revert disk', kindClass: 'op-edit' };
    }
    const choice = resolutions[item.path] ?? item.defaultResolution ?? 'keep_external';
    if (choice === 'force_revert' && item.conflictReason !== 'uneditable') {
      return { label: item.entry.kind === 'created' ? 'Force remove' : 'Force revert', kindClass: 'op-remove' };
    }
    return { label: 'Keep later edit', kindClass: 'op-conflict' };
  }

  async function runRenameAction(mode: 'preview' | 'apply'): Promise<void> {
    renameMode = mode;
    try {
      if (mode === 'preview') await ide.previewRename();
      else await ide.applyRename();
    } finally {
      renameMode = null;
    }
  }
</script>

{#if ideEditPreview.current}
  {@const preview = ideEditPreview.current}
  {#if preview.undo}
  {@const undo = preview.undo}
  {@const plan = undo.plan}
  {@const counts = undoActionCounts(plan, undoResolutions)}
  <Modal title={preview.title} width={680} onclose={() => undo.decide(null)}>
    <div class="rename-preview" data-testid="ide-undo-preview">
      <div class="rename-summary">
        Undo plan across {plural(plan.items.length, 'path')}
      </div>
      {#if plan.summaryNote}
        <div class="rename-source" data-testid="ide-undo-preview-summary">{plan.summaryNote}</div>
      {/if}
      {#if plan.hasConflicts}
        <div class="undo-callout" data-testid="ide-undo-conflict-callout">
          Later external edits are preserved by default. Choose an action on each conflicting path before undoing.
        </div>
      {/if}

      {#each plan.items as item (item.id)}
        {@const badge = undoBadgeMeta(item, undoResolutions)}
        {@const choice = undoResolutions[item.path] ?? item.defaultResolution ?? 'keep_external'}
        {@const hasExternalDiff = Boolean(item.externalDiff && item.externalDiff.regions.length > 0)}
        {@const hasRevertDiff = item.revertDiff.regions.length > 0}
        {@const activeDiffMode = undoDiffView[item.id] ?? (item.classification === 'external_edit_conflict' && choice === 'keep_external' && hasExternalDiff ? 'external' : 'revert')}
        {@const shownDiff = activeDiffMode === 'external' && item.externalDiff ? item.externalDiff : item.revertDiff}
        {@const expanded = Boolean(expandedDiffs[item.id])}
        {@const visibleRegions = expanded ? shownDiff.regions : shownDiff.previewRegions}
        <div
          class="rename-file"
          class:undo-conflict-card={item.classification === 'external_edit_conflict'}
          dir="ltr"
          data-testid="ide-undo-item"
          data-undo-classification={item.classification}
        >
          <div class="rename-file-head">
            <span class="op-badge {badge.kindClass}">{badge.label}</span>
            <span class="op-path">
              {#if item.entry.kind === 'renamed' && item.originalPath}
                {ide.relativePath(item.path)} → {ide.relativePath(item.originalPath)}
              {:else}
                {ide.relativePath(item.path)}
              {/if}
            </span>
            <span class="op-meta">
              ({item.location === 'tab' ? 'open tab' : item.location === 'disk' ? 'on disk' : 'missing'})
            </span>
          </div>

          {#if item.classification === 'external_edit_conflict'}
            {#if item.conflictDetail}
              <div class="undo-conflict-detail" dir="auto">{item.conflictDetail}</div>
            {/if}
            {#if item.conflictReason !== 'uneditable'}
              <div class="undo-choice-row" role="group" aria-label={`Conflict resolution for ${ide.relativePath(item.path)}`}>
                <button
                  type="button"
                  class="undo-choice-btn"
                  class:selected={choice === 'keep_external'}
                  aria-pressed={choice === 'keep_external'}
                  data-testid="ide-undo-keep-external"
                  onclick={() => setUndoResolution(item.path, 'keep_external')}
                >
                  {item.entry.kind === 'created' ? 'Keep file' : 'Keep later edit'}
                </button>
                <button
                  type="button"
                  class="undo-choice-btn undo-choice-danger"
                  class:selected={choice === 'force_revert'}
                  aria-pressed={choice === 'force_revert'}
                  data-testid="ide-undo-force-revert"
                  onclick={() => setUndoResolution(item.path, 'force_revert')}
                >
                  {item.entry.kind === 'created' ? 'Remove file anyway' : 'Force revert'}
                </button>
                {#if hasExternalDiff && hasRevertDiff}
                  <div class="undo-diff-switch" role="group" aria-label={`Diff view for ${ide.relativePath(item.path)}`}>
                    <button
                      type="button"
                      class="undo-diff-tab"
                      class:selected={activeDiffMode === 'external'}
                      aria-pressed={activeDiffMode === 'external'}
                      onclick={() => setUndoDiffView(item.id, 'external')}
                    >
                      Later edit
                    </button>
                    <button
                      type="button"
                      class="undo-diff-tab"
                      class:selected={activeDiffMode === 'revert'}
                      aria-pressed={activeDiffMode === 'revert'}
                      onclick={() => setUndoDiffView(item.id, 'revert')}
                    >
                      Revert diff
                    </button>
                  </div>
                {/if}
              </div>
            {/if}
          {/if}

          {#each visibleRegions as region, rIdx (`${item.id}:${activeDiffMode}:r${rIdx}:${region.oldStart}:${region.newStart}`)}
            {#if shownDiff.regions.length > 1 || rIdx > 0}
              <div class="diff-region-head">
                @@ {region.startLine === region.endLine ? `L${region.startLine}` : `L${region.startLine}–L${region.endLine}`} @@
              </div>
            {/if}
            {#each region.lines as ln, lIdx (`${item.id}:${activeDiffMode}:r${rIdx}:l${lIdx}:${ln.kind}:${ln.oldLine ?? 0}:${ln.newLine ?? 0}`)}
              {#if ln.kind === 'remove'}
                <div class="rename-before">- L{ln.oldLine}: {ln.text}</div>
              {:else if ln.kind === 'add'}
                <div class="rename-after">+ L{ln.newLine}: {ln.text}</div>
              {:else}
                <div class="rename-context">  L{ln.newLine ?? ln.oldLine}: {ln.text}</div>
              {/if}
            {/each}
            {#if !expanded && region.truncatedLines}
              <div class="diff-region-more">… +{plural(region.truncatedLines, 'more line')} in this region</div>
            {/if}
          {/each}

          {#if shownDiff.truncated}
            <div class="diff-hidden-bar">
              <span class="diff-hidden-text">
                {#if expanded}
                  Showing full diff ({plural(shownDiff.regions.length, 'changed region')})
                {:else}
                  {hiddenDiffSummary(shownDiff)}
                {/if}
              </span>
              <button
                type="button"
                class="diff-toggle-btn"
                aria-expanded={expanded}
                onclick={() => toggleDiff(item.id)}
              >
                {expanded ? 'Show summary' : 'Show full diff'}
              </button>
            </div>
          {/if}
        </div>
      {/each}
    </div>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => undo.decide(null)}>Cancel</button>
      <button
        type="button"
        class="btn primary"
        disabled={counts.applyCount === 0}
        title={counts.applyCount === 0 ? 'All conflicting paths are set to keep later edits' : undefined}
        data-testid="ide-undo-confirm"
        onclick={() => undo.decide({ ...undoResolutions })}
      >
        {undoConfirmLabel(plan, undoResolutions)}
      </button>
    {/snippet}
  </Modal>
  {:else}
  {@const ops = previewOperationsOf(preview)}
  {@const hasResourceOps = ops.some((o) => o.kind !== 'edit')}
  <Modal title={preview.title} width={640} onclose={() => preview.decide(false)}>
    <div class="rename-preview" data-testid="ide-edit-preview">
      <div class="rename-summary">
        {#if hasResourceOps}
          {plural(ops.length, 'operation')} across {plural(touchedFileCount(ops), 'file')}
        {:else}
          Updates {plural(preview.files.length, 'file')}
        {/if}
      </div>
      {#if preview.note}<div class="rename-source" data-testid="ide-edit-preview-note">{preview.note}</div>{/if}

      {#each ops as op (op.id)}
        <div class="rename-file" dir="ltr" data-testid="ide-edit-preview-op" data-op-kind={op.kind}>
          {#if op.kind === 'create'}
            <div class="rename-file-head">
              <span class="op-step">{op.step}</span>
              <span class="op-badge op-create">Create</span>
              <span class="op-path">{ide.relativePath(op.path)}</span>
              {#if op.skipped}
                <span class="op-meta">(already exists · skipped)</span>
              {:else if op.overwrite}
                <span class="op-meta">(overwrite)</span>
              {/if}
            </div>
          {:else if op.kind === 'rename'}
            <div class="rename-file-head">
              <span class="op-step">{op.step}</span>
              <span class="op-badge op-rename">Rename</span>
              <span class="op-path">{ide.relativePath(op.oldPath)} → {ide.relativePath(op.newPath)}</span>
              {#if op.skipped}
                <span class="op-meta">(skipped)</span>
              {:else if op.overwrite}
                <span class="op-meta">(overwrite)</span>
              {/if}
            </div>
          {:else}
            {@const expanded = Boolean(expandedDiffs[op.id])}
            {@const visibleRegions = expanded ? op.diff.regions : op.diff.previewRegions}
            <div class="rename-file-head">
              {#if hasResourceOps}
                <span class="op-step">{op.step}</span>
                <span class="op-badge op-edit">Edit</span>
              {/if}
              <span class="op-path">{ide.relativePath(op.path)}</span>
              <span class="op-meta">
                ({plural(op.occurrences, 'change')}{#if op.diff.regions.length > 1} · {plural(op.diff.regions.length, 'region')}{/if})
              </span>
            </div>

            {#each visibleRegions as region, rIdx (`${op.id}:r${rIdx}:${region.oldStart}:${region.newStart}`)}
              {#if op.diff.regions.length > 1 || rIdx > 0}
                <div class="diff-region-head" data-testid="ide-edit-preview-region">
                  @@ {region.startLine === region.endLine ? `L${region.startLine}` : `L${region.startLine}–L${region.endLine}`} @@
                </div>
              {/if}
              {#each region.lines as ln, lIdx (`${op.id}:r${rIdx}:l${lIdx}:${ln.kind}:${ln.oldLine ?? 0}:${ln.newLine ?? 0}`)}
                {#if ln.kind === 'remove'}
                  <div class="rename-before">- L{ln.oldLine}: {ln.text}</div>
                {:else if ln.kind === 'add'}
                  <div class="rename-after">+ L{ln.newLine}: {ln.text}</div>
                {:else}
                  <div class="rename-context">  L{ln.newLine ?? ln.oldLine}: {ln.text}</div>
                {/if}
              {/each}
              {#if !expanded && region.truncatedLines}
                <div class="diff-region-more">… +{plural(region.truncatedLines, 'more line')} in this region</div>
              {/if}
            {/each}

            {#if op.diff.truncated}
              <div class="diff-hidden-bar" data-testid="ide-edit-preview-hidden">
                <span class="diff-hidden-text">
                  {#if expanded}
                    Showing full diff ({plural(op.diff.regions.length, 'changed region')})
                  {:else}
                    {hiddenDiffSummary(op.diff)}
                  {/if}
                </span>
                <button
                  type="button"
                  class="diff-toggle-btn"
                  aria-expanded={expanded}
                  data-testid="ide-edit-preview-toggle-full"
                  onclick={() => toggleDiff(op.id)}
                >
                  {expanded ? 'Show summary' : 'Show full diff'}
                </button>
              </div>
            {/if}
          {/if}
        </div>
      {/each}
    </div>
    {#snippet footer()}
      <button type="button" class="btn" onclick={() => preview.decide(false)}>Cancel</button>
      <button type="button" class="btn primary" onclick={() => preview.decide(true)}>Apply</button>
    {/snippet}
  </Modal>
  {/if}
{:else if ide.renameState.open}
  <Modal
    title="Rename symbol across workspace"
    width={640}
    dismissable={!ide.renameState.loading}
    onclose={() => (ide.renameState.open = false)}
  >
    <div class="rename-modal">
      {#if ide.renameState.symbol}
        <div class="rename-origin" dir="ltr">
          Renaming <code>{ide.renameState.symbol}</code> in {ide.relativePath(ide.renameState.path)}
        </div>
      {/if}
      <div class="rename-row">
        <input
          class="rename-input"
          type="text"
          dir="ltr"
          data-autofocus
          aria-label="New symbol name"
          placeholder="New identifier name…"
          bind:value={ide.renameState.newName}
          onkeydown={(e) => {
            if (e.key === 'Enter' && !isImeComposing(e) && !ide.renameState.loading && ide.renameState.newName.trim()) {
              e.preventDefault();
              void runRenameAction(previewed ? 'apply' : 'preview');
            }
          }}
        />
        <button
          type="button"
          class="btn small"
          disabled={!ide.renameState.newName.trim() || ide.renameState.loading}
          onclick={() => void runRenameAction('preview')}
        >
          {ide.renameState.loading && renameMode === 'preview' ? 'Previewing…' : 'Preview'}
        </button>
      </div>

      {#if ide.renameState.error}
        <p class="rename-err" use:announceShown={{ text: ide.renameState.error, assertive: true }}>
          {ide.renameState.error}
        </p>
      {/if}

      {#if ide.renameState.edits.length > 0}
        <div class="rename-preview">
          <div class="rename-summary">Updates across {plural(ide.renameState.edits.length, 'file')}</div>
          {#if ide.renameState.source === 'text'}
            <div class="rename-source" data-testid="ide-rename-text-match">
              Text match: no language server answered, so these are whole-word matches in files of the same language. Check each one before renaming.
            </div>
          {/if}
          {#each ide.renameState.edits as edit (edit.path)}
            {@const expanded = Boolean(expandedRenameFiles[edit.path])}
            {@const hasMoreLines = edit.preview_lines.length > RENAME_COMPACT_LINES}
            {@const visibleLines = expanded ? edit.preview_lines : edit.preview_lines.slice(0, RENAME_COMPACT_LINES)}
            {@const serverHidden = Math.max(0, edit.occurrences - edit.preview_lines.length)}
            <div class="rename-file" dir="ltr">
              <div class="rename-file-head">
                <span class="op-path">{ide.relativePath(edit.path)}</span>
                <span class="op-meta">({plural(edit.occurrences, 'occurrence')})</span>
              </div>
              {#each visibleLines as pl, idx (`${edit.path}:${pl.line}:${idx}`)}
                {#if pl.before === pl.after}
                  <div class="rename-context">  L{pl.line}: {pl.before}</div>
                {:else}
                  {#if pl.before}<div class="rename-before">- L{pl.line}: {pl.before}</div>{/if}
                  {#if pl.after || !pl.before}<div class="rename-after">+ L{pl.line}: {pl.after}</div>{/if}
                {/if}
              {/each}
              {#if hasMoreLines || serverHidden > 0}
                <div class="diff-hidden-bar">
                  <span class="diff-hidden-text">
                    {#if hasMoreLines && !expanded}
                      +{plural(edit.preview_lines.length - RENAME_COMPACT_LINES + serverHidden, 'more change')} hidden
                    {:else if serverHidden > 0}
                      +{plural(serverHidden, 'more occurrence')} in file
                    {:else}
                      Showing all {plural(edit.preview_lines.length, 'change')}
                    {/if}
                  </span>
                  {#if hasMoreLines}
                    <button
                      type="button"
                      class="diff-toggle-btn"
                      aria-expanded={expanded}
                      onclick={() => toggleRenameFile(edit.path)}
                    >
                      {expanded ? 'Show summary' : 'Show full diff'}
                    </button>
                  {/if}
                </div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </div>

    {#snippet footer()}
      <button type="button" class="btn" disabled={ide.renameState.loading} onclick={() => (ide.renameState.open = false)}>
        Cancel
      </button>
      <button
        type="button"
        class="btn primary"
        disabled={!previewed || ide.renameState.loading}
        title={previewed ? undefined : 'Preview the changes first'}
        onclick={() => void runRenameAction('apply')}
      >
        {ide.renameState.loading && renameMode === 'apply' ? 'Renaming…' : 'Rename'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  .rename-modal { display: flex; flex-direction: column; gap: var(--sp-4); }
  .rename-origin { font-size: var(--fs-xs); color: var(--text-dim); }
  .rename-origin code { font-family: var(--font-mono); color: var(--text); }
  .rename-row { display: flex; gap: var(--sp-3); }
  .rename-input {
    flex: 1; block-size: var(--sp-9); padding-inline: var(--sp-5); font-family: var(--font-mono); font-size: var(--fs-s);
    background: var(--surface-2); color: var(--text); border: 1px solid var(--control-border); border-radius: var(--radius-s);
  }
  .rename-err { margin: 0; color: var(--danger); font-size: var(--fs-xs); }
  .rename-preview {
    display: flex; flex-direction: column; gap: var(--sp-3); max-block-size: min(52vh, 420px); overflow-y: auto;
    padding-block: var(--sp-4); padding-inline: var(--sp-5); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); font-size: var(--fs-xs);
  }
  .rename-summary { font-weight: 600; color: var(--text); }
  .rename-source { color: var(--text-dim); }
  .rename-file {
    display: flex; flex-direction: column; gap: var(--sp-1);
    font-family: var(--font-mono); font-size: var(--fs-xs);
    border-block-start: 1px solid var(--border); padding-block-start: var(--sp-3);
  }
  .rename-file-head {
    display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2);
    color: var(--text); font-weight: 500; margin-block-end: var(--sp-1);
  }
  .op-step {
    display: inline-flex; align-items: center; justify-content: center; min-inline-size: var(--sp-6);
    padding-inline: var(--sp-1); border-radius: var(--radius-s);
    background: var(--surface-3); color: var(--text-dim); font-size: var(--fs-xs); font-weight: 600;
  }
  .op-badge {
    display: inline-flex; align-items: center; padding-block: var(--sp-1); padding-inline: var(--sp-2);
    border-radius: var(--radius-s); font-family: var(--font-ui); font-size: var(--fs-xs); font-weight: 600; line-height: 1;
  }
  .op-create { background: var(--success-soft); color: var(--success); }
  .op-rename { background: var(--info-soft); color: var(--info); }
  .op-edit { background: var(--accent-soft); color: var(--accent-text); }
  .op-remove { background: var(--danger-soft); color: var(--danger); }
  .op-conflict { background: var(--warning-soft); color: var(--warning); }
  .op-noop { background: var(--surface-3); color: var(--text-dim); }
  .undo-callout {
    padding-block: var(--sp-2); padding-inline: var(--sp-3);
    border-radius: var(--radius-s); border-inline-start: 2px solid var(--warning);
    background: var(--warning-soft); color: var(--warning);
    font-family: var(--font-ui); font-size: var(--fs-xs);
  }
  .undo-conflict-card {
    padding-inline-start: var(--sp-3);
    border-inline-start: 2px solid var(--warning);
  }
  .undo-conflict-detail {
    color: var(--warning); font-family: var(--font-ui); font-size: var(--fs-xs);
    margin-block-end: var(--sp-1);
  }
  .undo-choice-row {
    display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2);
    margin-block: var(--sp-1) var(--sp-2); font-family: var(--font-ui);
  }
  .undo-choice-btn, .undo-diff-tab {
    border: 1px solid var(--control-border); background: var(--surface-2); color: var(--text-dim);
    border-radius: var(--radius-s); padding-block: var(--sp-1); padding-inline: var(--sp-3);
    font-family: var(--font-ui); font-size: var(--fs-xs); font-weight: 500; cursor: pointer;
  }
  .undo-choice-btn:hover, .undo-diff-tab:hover { background: var(--hover); color: var(--text); }
  .undo-choice-btn:focus-visible, .undo-diff-tab:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .undo-choice-btn.selected {
    background: var(--accent-soft); border-color: var(--accent-text); color: var(--accent-text);
  }
  .undo-choice-btn.undo-choice-danger.selected {
    background: var(--danger-soft); border-color: var(--danger); color: var(--danger);
  }
  .undo-diff-switch {
    display: inline-flex; align-items: center; gap: var(--sp-1); margin-inline-start: auto;
  }
  .undo-diff-tab.selected {
    background: var(--surface-3); border-color: var(--border-strong); color: var(--text);
  }
  .op-path { color: var(--text); word-break: break-all; }
  .op-meta { color: var(--text-dim); font-weight: 400; }
  .diff-region-head {
    color: var(--text-dim); font-size: var(--fs-xs);
    margin-block-start: var(--sp-2); padding-inline: var(--sp-2); padding-block: var(--sp-1);
    background: var(--surface-3); border-radius: var(--radius-s);
  }
  .rename-before, .rename-after, .rename-context {
    padding-inline: var(--sp-2); padding-block: var(--sp-1); border-radius: var(--radius-s);
    white-space: pre-wrap; word-break: break-word;
  }
  .rename-before { color: var(--danger); background: var(--danger-soft); }
  .rename-after { color: var(--success); background: var(--success-soft); }
  .rename-context { color: var(--text-dim); }
  .diff-region-more { color: var(--text-dim); padding-inline: var(--sp-2); font-family: var(--font-ui); }
  .diff-hidden-bar {
    display: flex; align-items: center; justify-content: space-between; gap: var(--sp-3);
    margin-block-start: var(--sp-2); padding-block: var(--sp-2); padding-inline: var(--sp-3);
    background: var(--surface-3); border-radius: var(--radius-s); font-family: var(--font-ui);
  }
  .diff-hidden-text { color: var(--text-dim); font-size: var(--fs-xs); }
  .diff-toggle-btn {
    border: 1px solid var(--control-border); background: var(--surface-2); color: var(--accent-text);
    border-radius: var(--radius-s); padding-block: var(--sp-1); padding-inline: var(--sp-3);
    font-family: var(--font-ui); font-size: var(--fs-xs); font-weight: 500; cursor: pointer;
  }
  .diff-toggle-btn:hover { background: var(--hover); }
  .diff-toggle-btn:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
</style>
