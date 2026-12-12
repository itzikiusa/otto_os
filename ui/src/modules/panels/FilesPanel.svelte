<script lang="ts">
  // FilesPanel: multi-section file tree container (up to 4 sections).
  // When showing a single section (the common case), the redundant toolbar
  // stays hidden — "Add file section" lives in the FileTree's single header
  // menu so every vertical pixel goes to the tree.
  import { rightPanel } from '../../lib/stores/rightPanel.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { sessionFs } from '../../lib/api/fs';
  import FileTree from './FileTree.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  interface Section {
    id: number;
    root: string | undefined;
  }

  let nextId = $state(1);
  let sections: Section[] = $state([{ id: nextId++, root: undefined }]);
  const MAX = 4;

  const sessionSource = $derived.by(() => {
    const s = ws.activeSession;
    return rightPanel.session && s?.cwd ? sessionFs(s.id, s.cwd) : null;
  });

  function addSection(): void {
    if (sections.length >= MAX) return;
    sections = [...sections, { id: nextId++, root: undefined }];
  }

  function removeSection(id: number): void {
    if (sections.length <= 1) return;
    sections = sections.filter((s) => s.id !== id);
  }
</script>

<div class="fp-wrap">
  {#if sections.length > 1}
    <div class="fp-toolbar">
      <span class="fp-count dim">{sections.length} / {MAX} sections</span>
      <button
        type="button"
        class="btn small ghost fp-add-btn"
        disabled={sections.length >= MAX}
        title={sections.length >= MAX ? `Up to ${MAX} file sections` : 'Add file section'}
        aria-label="Add file section"
        onclick={addSection}
      >
        <Icon name="plus" size={13} />
        <span class="fp-add-label">Add section</span>
      </button>
    </div>
  {/if}

  <div class="fp-sections">
    {#each sections as section, i (section.id)}
      {#if i > 0}
        <div class="fp-divider"></div>
      {/if}
      <div class="fp-section">
        {#key rightPanel.session ? ws.activeSessionId : (rightPanel.threadFolder ?? ws.currentId)}
        <FileTree
          root={section.root ?? (rightPanel.folder || undefined)}
          primary={i === 0}
          navigation
          lister={sessionSource?.lister}
          reader={sessionSource?.reader}
          onAddSection={sections.length < MAX ? addSection : undefined}
          onClose={sections.length > 1 ? () => removeSection(section.id) : undefined}
        />
        {/key}
      </div>
    {/each}
  </div>
</div>

<style>
  .fp-wrap {
    display: flex;
    flex-direction: column;
    height: 100%;
    overflow: hidden;
  }
  .fp-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding-block: 4px;
    padding-inline: 8px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    flex-shrink: 0;
  }
  .fp-count {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
  }
  .fp-add-btn {
    padding-inline: 6px;
    font-size: var(--fs-xs);
  }
  .fp-add-label {
    white-space: nowrap;
  }
  .fp-sections {
    flex: 1;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    min-height: 0;
  }
  .fp-section {
    flex: 1 1 0;
    min-height: 80px;
    overflow: hidden;
    display: flex;
    flex-direction: column;
  }
  .fp-divider {
    flex-shrink: 0;
    block-size: 2px;
    background: var(--separator);
  }
</style>
