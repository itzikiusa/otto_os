<script lang="ts">
  // The one row over the content: back / forward, the open documents as tabs,
  // and for a note its save state, its view (Read | Edit | Split) and its ⋯.
  import { onDestroy, tick, untrack } from 'svelte';
  import { announceShown, focusAppContent } from '../../lib/announce.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { nextTabIndex } from '../../lib/tabKeys';
  import { noteMenuItems, openHistoryMenu, type NoteActions } from './noteMenus';
  import { vault, type VaultNoteViewMode } from './vault.svelte';
  import { openVaultTabMenu } from './vaultTabMenu';

  interface Props extends NoteActions {
    onmode: (mode: VaultNoteViewMode) => void;
  }
  let { onmode, ...actions }: Props = $props();

  const tabId = $props.id();
  const onNote = $derived(vault.centerMode === 'note' && !!vault.note);
  const MODES = [
    { id: 'read', label: 'Read', title: 'Read (⌘E)' },
    { id: 'edit', label: 'Edit', title: 'Edit (⌘E)' },
    { id: 'split', label: 'Split', title: 'Split edit and preview' },
  ] as const;

  // -- brief "Saved" confirmation ----------------------------------------------
  let savedFlash = $state(false);
  let savedFlashTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    const ts = vault.lastSavedAt;
    if (!ts) return;
    untrack(() => {
      savedFlash = true;
      if (savedFlashTimer) clearTimeout(savedFlashTimer);
      savedFlashTimer = setTimeout(() => { savedFlash = false; savedFlashTimer = null; }, 2200);
    });
  });
  onDestroy(() => { if (savedFlashTimer) clearTimeout(savedFlashTimer); });

  function navigateTabs(e: KeyboardEvent, index: number): void {
    if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey) return;
    const strip = (e.currentTarget as HTMLElement).closest('.tabstrip');
    if (!strip) return;
    const next = nextTabIndex(e.key, index, vault.tabs.length, { rtl: getComputedStyle(strip).direction === 'rtl' });
    if (next < 0) return;
    e.preventDefault();
    strip.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
    void vault.activateTab(next);
  }

  async function closeDocumentTab(index: number): Promise<void> {
    await vault.closeTab(index);
    await tick();
    if (document.activeElement !== document.body) return;
    const selected = document.getElementById(`${tabId}-${vault.activeTab}`);
    if (selected) selected.focus();
    else void focusAppContent();
  }
</script>

<div class="note-bar">
  <div class="bar-row">
    <div class="nav-group">
      <button type="button" class="icon-btn nav-action" aria-label="Back" title="Back (⌘[ · right-click for history)" disabled={!vault.canGoBack} onclick={() => void vault.navigateBack()} oncontextmenu={(e) => openHistoryMenu(e, 'back')} data-testid="vault-nav-back"><Icon name="chevronLeft" size={14} /></button>
      <button type="button" class="icon-btn nav-action" aria-label="Forward" title="Forward (⌘] · right-click for history)" disabled={!vault.canGoForward} onclick={() => void vault.navigateForward()} oncontextmenu={(e) => openHistoryMenu(e, 'forward')} data-testid="vault-nav-forward"><Icon name="chevronRight" size={14} /></button>
    </div>
    <div class="tabstrip scroll-thin">
      <!-- Keep close buttons outside the tablist’s accessibility tree. -->
      <div class="sr-only" role="tablist" aria-label="Open notes" aria-owns={vault.tabs.map((_, i) => `${tabId}-${i}`).join(' ')}></div><!-- ui-guards: allow — closable document tabs with roving focus -->
      {#each vault.tabs as t, i (t.kind + ':' + t.path)}
        {@const fileName = t.path.split('/').pop() ?? t.path}
        {@const tabName = t.kind === 'note' ? fileName.replace(/\.md$/i, '') : fileName}
        <div
          class="vtab"
          class:active={i === vault.activeTab && (vault.centerMode === 'note' || vault.centerMode === 'file')}
          role="presentation"
          use:rowMenu
          oncontextmenu={(e) => openVaultTabMenu(e, i, t, vault)}
        >
          <button
            class="vtab-main"
            role="tab"
            id="{tabId}-{i}"
            aria-selected={i === vault.activeTab}
            tabindex={i === Math.max(0, vault.activeTab) ? 0 : -1}
            title={t.path}
            onkeydown={(e) => navigateTabs(e, i)}
            onclick={() => void vault.activateTab(i)}
            onauxclick={(e) => {
              if (e.button === 1) void vault.closeTab(i);
            }}
          >
            {#if t.kind === 'file'}<Icon name="file" size={12} />{/if}
            <span class="vtab-name">{tabName}</span>
            {#if i === vault.activeTab && t.kind === 'note' && (vault.dirty || vault.conflict)}
              <span class="vtab-dirty" class:conflict={vault.conflict} title={vault.conflict ? 'Conflict with disk' : 'Unsaved changes'}></span>
            {/if}
          </button>
          <button
            class="vtab-close"
            title="Close tab"
            aria-label="Close {tabName}"
            onclick={() => void closeDocumentTab(i)}><Icon name="x" size={12} /></button
          >
        </div>
      {/each}
    </div>
    {#if onNote}
      <div class="note-tools">
        {#if vault.saving}<span class="save-state" use:announceShown={'Saving…'}>Saving…</span>
        {:else if vault.dirty && !vault.saveError}<button type="button" class="btn small ghost" title="Save now (⌘S)" onclick={() => void vault.saveNow()}>Unsaved</button>
        {:else if savedFlash && !vault.saveError}<span class="save-state ok">Saved</span>{/if}
        <div class="segmented view-seg" role="group" aria-label="Note view mode" data-testid="vault-view-mode">
          {#each MODES as m (m.id)}
            <button type="button" aria-pressed={vault.viewMode === m.id} title={m.title} onclick={() => onmode(m.id)}>{m.label}</button>
          {/each}
        </div>
        <button type="button" class="icon-btn nav-action" title="More note actions" aria-label="More note actions" aria-haspopup="menu"
          onclick={(e) => ctxMenu.showAt(e.currentTarget, noteMenuItems(actions), { align: 'end' })}><Icon name="more" size={14} /></button>
      </div>
    {/if}
  </div>
</div>

<style>
  .note-bar { container-type: inline-size; border-block-end: 1px solid var(--separator); }
  .bar-row { display: flex; align-items: center; gap: var(--sp-4); min-block-size: 36px; padding-inline: var(--sp-5); }
  .nav-group, .note-tools { display: inline-flex; align-items: center; flex-shrink: 0; }
  .note-tools { gap: var(--sp-4); margin-inline-start: auto; }
  .tabstrip { display: flex; align-items: center; gap: 2px; flex: 1; min-inline-size: 0; padding-block: 2px; overflow-x: auto; }
  .vtab {
    display: inline-flex; align-items: center; flex-shrink: 0; max-inline-size: 220px; padding-inline-end: 6px;
    border-radius: var(--radius-m); font-size: var(--fs-m); color: var(--text-dim); user-select: none; white-space: nowrap;
  }
  .vtab:hover { background: var(--hover); }
  .vtab.active { color: var(--text); font-weight: 600; background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .vtab-main {
    display: inline-flex; align-items: center; gap: 6px; min-inline-size: 0; min-block-size: 28px; padding-block: 0; padding-inline: 10px 4px;
    border: none; border-radius: var(--radius-m); background: none; color: inherit; font: inherit; cursor: pointer;
  }
  .vtab-name { overflow: hidden; text-overflow: ellipsis; min-inline-size: 0; }
  .vtab-dirty { width: 6px; height: 6px; border-radius: 999px; background: var(--accent-solid); flex-shrink: 0; }
  .vtab-dirty.conflict { background: var(--warning); }
  .vtab-close {
    display: inline-flex; align-items: center; justify-content: center; width: 16px; height: 16px;
    border: none; border-radius: var(--radius-s); background: none; color: var(--text-dim); flex-shrink: 0; cursor: pointer; padding: 0;
  }
  .vtab-close:hover { background: var(--hover); color: var(--text); }
  .save-state { font-size: var(--fs-xs); font-weight: 400; color: var(--text-dim); }
  .save-state.ok { color: var(--success); }
  /* No room for tabs beside the tools: they take their own line. */
  @container (max-width: 560px) {
    .bar-row { flex-wrap: wrap; row-gap: 0; }
    .tabstrip { order: 1; flex: 1 0 100%; }
  }
  @media (pointer: coarse), (max-width: 640px) {
    .nav-action { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
    .vtab-main { min-block-size: var(--hit-min); }
    .vtab-close { width: var(--hit-min); height: var(--hit-min); }
  }
</style>
