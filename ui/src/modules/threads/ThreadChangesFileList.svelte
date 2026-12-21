<script lang="ts">
  // Changed-files list for ThreadChangesTab.svelte: groups working-tree files
  // into Staged / Partially staged / Unstaged when mixed, surfaces agent-edit
  // ownership & ambiguity badges, and exposes bindable scroll container for
  // OT-03.30 scroll restoration.
  import { copyWithToast } from '../../lib/clipboard';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { kindLabel, kindTone } from './changesHelpers';
  import {
    ownershipLabel,
    ownershipTone,
    type ChangeGroup,
    type EnrichedChangeRow,
  } from './changesOwnership';

  export interface CommitChangeRow {
    path: string;
    oldPath: string | null;
    kind: string;
    added: number | null;
    deleted: number | null;
  }

  interface Props {
    activeScope: 'working' | 'commits';
    workingGroups: readonly ChangeGroup[];
    hasMultipleGroups: boolean;
    commitRows: readonly CommitChangeRow[];
    selectedPath: string | null;
    onselect: (path: string) => void;
    onstage: (row: EnrichedChangeRow) => void;
    ondiscard: (row: EnrichedChangeRow) => void;
    onopenfile: (path: string) => void;
    listEl?: HTMLDivElement | null;
  }
  let {
    activeScope,
    workingGroups,
    hasMultipleGroups,
    commitRows,
    selectedPath,
    onselect,
    onstage,
    ondiscard,
    onopenfile,
    listEl = $bindable<HTMLDivElement | null>(null),
  }: Props = $props();

  function stageBtnLabel(ch: EnrichedChangeRow): string {
    if (ch.stageState === 'staged') return `Unstage ${ch.path}`;
    if (ch.stageState === 'mixed') return `Stage remaining unstaged edits in ${ch.path}`;
    return `Stage ${ch.path}`;
  }

  function stageBtnTitle(ch: EnrichedChangeRow): string {
    if (ch.stageState === 'staged') return 'Unstage file (keeps other staged files)';
    if (ch.stageState === 'mixed') return 'Stage remaining unstaged edits…';
    return 'Stage file';
  }

  function discardBtnTitle(ch: EnrichedChangeRow): string {
    if (ch.stageState === 'mixed') return 'Discard unstaged edits only (keeps staged hunks)…';
    if (ch.untracked) return 'Delete untracked file…';
    if (ch.stageState === 'staged') return 'Discard staged changes…';
    return 'Discard unstaged changes…';
  }

  function ownershipTitle(ch: EnrichedChangeRow): string {
    if (ch.ambiguousReason) return ch.ambiguousReason;
    if (ch.ownershipKind === 'this-agent') return 'Edited by this thread’s agent';
    if (ch.ownershipKind === 'other-agent') return `Edited by ${ch.owners.map((o) => o.title).join(', ')}`;
    return 'Local working-tree edit';
  }
</script>

<div class="tcf-files" bind:this={listEl} data-testid="changes-file-list">
  {#if activeScope === 'working'}
    {#each workingGroups as group (group.id)}
      {#if hasMultipleGroups}
        <div class="tcf-group-head" data-testid="changes-group-{group.id}">
          <span>{group.label}</span>
          <span class="tcf-group-count mono">{group.rows.length}</span>
        </div>
      {/if}
      {#each group.rows as ch (ch.path)}
        <div class="tcf-file-row" class:selected={selectedPath === ch.path} class:ambiguous={ch.ambiguousOwnership} data-stage-state={ch.stageState} data-ownership={ch.ownershipKind}>
          <button
            type="button"
            class="tcf-file-btn"
            dir="ltr"
            title={ch.oldPath && ch.oldPath !== ch.path ? `${ch.oldPath} → ${ch.path}` : ch.path}
            onclick={() => onselect(ch.path)}
          >
            <span title={kindLabel(ch.kind)}>
              <Badge tone={kindTone(ch.kind)} variant="outline" label={ch.kind.slice(0, 1).toUpperCase()} />
            </span>
            <span class="mono ellipsis">{ch.path}</span>
            {#if ch.stageState === 'mixed'}
              <span title="Has both staged hunks and unstaged working-tree edits">
                <Badge tone="warn" variant="outline" label="Mixed" />
              </span>
            {/if}
            {#if ch.ownershipKind !== 'local'}
              <span title={ownershipTitle(ch)}>
                <Badge tone={ownershipTone(ch.ownershipKind)} label={ownershipLabel(ch.ownershipKind, ch.owners.length)} />
              </span>
            {/if}
            {#if ch.added || ch.deleted}
              <span class="tcf-counts mono">
                {#if ch.added}<span class="tcf-add">+{ch.added}</span>{/if}
                {#if ch.deleted}<span class="tcf-del">-{ch.deleted}</span>{/if}
              </span>
            {/if}
          </button>
          <button
            type="button"
            class="icon-btn reveal-on-hover"
            aria-label="Copy path {ch.path}"
            title="Copy path"
            onclick={() => void copyWithToast(ch.path, 'file path')}
          >
            <Icon name="copy" size={12} />
          </button>
          <button
            type="button"
            class="icon-btn reveal-on-hover"
            aria-label={stageBtnLabel(ch)}
            title={stageBtnTitle(ch)}
            data-testid="changes-stage-btn"
            onclick={() => onstage(ch)}
          >
            <Icon name={ch.stageState === 'staged' ? 'minus' : 'plus'} size={12} />
          </button>
          <button
            type="button"
            class="icon-btn reveal-on-hover"
            aria-label="Discard changes to {ch.path}"
            title={discardBtnTitle(ch)}
            data-testid="changes-discard-btn"
            onclick={() => ondiscard(ch)}
          >
            <Icon name="undo" size={12} />
          </button>
          <button
            type="button"
            class="icon-btn"
            aria-label="Open {ch.path} in Files"
            title="Open in Files tab"
            onclick={() => onopenfile(ch.path)}
          >
            <Icon name="file" size={12} />
          </button>
        </div>
      {/each}
    {/each}
  {:else}
    {#each commitRows as ch (ch.path)}
      <div class="tcf-file-row" class:selected={selectedPath === ch.path}>
        <button
          type="button"
          class="tcf-file-btn"
          dir="ltr"
          title={ch.oldPath && ch.oldPath !== ch.path ? `${ch.oldPath} → ${ch.path}` : ch.path}
          onclick={() => onselect(ch.path)}
        >
          <span title={kindLabel(ch.kind)}>
            <Badge tone={kindTone(ch.kind)} variant="outline" label={ch.kind.slice(0, 1).toUpperCase()} />
          </span>
          <span class="mono ellipsis">{ch.path}</span>
          {#if ch.added || ch.deleted}
            <span class="tcf-counts mono">
              {#if ch.added}<span class="tcf-add">+{ch.added}</span>{/if}
              {#if ch.deleted}<span class="tcf-del">-{ch.deleted}</span>{/if}
            </span>
          {/if}
        </button>
        <button
          type="button"
          class="icon-btn reveal-on-hover"
          aria-label="Copy path {ch.path}"
          title="Copy path"
          onclick={() => void copyWithToast(ch.path, 'file path')}
        >
          <Icon name="copy" size={12} />
        </button>
        <button
          type="button"
          class="icon-btn"
          aria-label="Open {ch.path} in Files"
          title="Open in Files tab"
          onclick={() => onopenfile(ch.path)}
        >
          <Icon name="file" size={12} />
        </button>
      </div>
    {/each}
  {/if}
</div>

<style>
  .tcf-files {
    max-block-size: min(34%, 208px);
    overflow-y: auto;
    padding: 4px 6px;
    border-block-end: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex-shrink: 0;
  }
  .tcf-group-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-block: var(--sp-1);
    padding-inline: var(--sp-3);
    margin-block-start: var(--sp-1);
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text-dim);
  }
  .tcf-group-head:first-child {
    margin-block-start: 0;
  }
  .tcf-group-count {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tcf-file-row {
    display: flex;
    align-items: center;
    gap: 4px;
    border-radius: var(--radius-s);
  }
  .tcf-file-row:hover {
    background: var(--hover);
  }
  .tcf-file-row.selected {
    background: var(--accent-soft);
  }
  .tcf-file-row.ambiguous {
    border-inline-start: 2px solid var(--warning);
  }
  .tcf-file-btn {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
  }
  .tcf-counts {
    margin-inline-start: auto;
    display: inline-flex;
    gap: 4px;
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .tcf-add {
    color: var(--success);
  }
  .tcf-del {
    color: var(--danger);
  }
</style>
