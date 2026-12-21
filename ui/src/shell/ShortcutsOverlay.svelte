<script lang="ts">
  // Keyboard-shortcut cheat sheet, triggered by `?` (handled in App.svelte).
  // A shared Modal: Esc / backdrop / ✕ close it, focus is trapped, and it
  // registers as an overlay (the live browser's native webview hides under
  // it). The binding list is derived from the KEYMAP in lib/shortcutSheet.ts so it
  // stays in lockstep with the actual chords.
  import Modal from '../lib/components/Modal.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import { announceShown } from '../lib/announce.svelte';
  import { shortcuts, type ShortcutBinding } from '../lib/desktop';
  import { desktopShortcut, shortcutConflict } from '../lib/shortcutConflicts';
  import { prettyChord } from '../lib/chords';
  import { KEYMAP } from '../lib/shortcutSheet';
  import { shortcutChips } from '../lib/shortcutChips';

  interface Props {
    open: boolean;
    onclose: () => void;
  }
  let { open, onclose }: Props = $props();

  let registered = $state.raw<ShortcutBinding[]>([]);
  $effect(() => {
    if (!open) return;
    let closed = false;
    void shortcuts.list().then(rows => { if (!closed) registered = rows; }, () => {});
    return () => { closed = true; };
  });

  const groups = $derived(KEYMAP.map(group => registered.length && group.category.startsWith('System-wide')
    ? { ...group, bindings: registered.map(row => ({
        keys: prettyChord(row.accel), label: [row.label, row.error || shortcutConflict(row.accel)].filter(Boolean).join(' · '),
      })) }
    : { ...group, bindings: group.bindings.map(binding => {
      const menu = desktopShortcut(binding.keys);
      return menu ? { ...binding, label: binding.label + ' · Desktop menu · ' + menu } : binding;
    }) }));
  let query = $state('');
  let searchEl: HTMLInputElement | null = $state(null);

  $effect(() => {
    if (!open) query = '';
  });

  const filteredGroups = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return groups;
    return groups.map((group) => {
      if (group.category.toLowerCase().includes(q)) return group;
      const bindings = group.bindings.filter(
        (b) => b.label.toLowerCase().includes(q) || b.keys.toLowerCase().includes(q),
      );
      return { ...group, bindings };
    }).filter((g) => g.bindings.length > 0);
  });
</script>

{#if open}
  <Modal title="Keyboard shortcuts" width={720} {onclose}>
    <div class="sc-search">
      <Icon name="search" size={13} />
      <input
        dir="auto"
        bind:this={searchEl}
        bind:value={query}
        class="sc-search-input"
        type="text"
        placeholder="Filter shortcuts by action, category, or key…"
        aria-label="Filter keyboard shortcuts"
        data-autofocus
        spellcheck="false"
      />
      {#if query}
        <button
          type="button"
          class="icon-btn sc-clear"
          aria-label="Clear filter"
          title="Clear filter"
          onclick={() => {
            query = '';
            searchEl?.focus();
          }}
        >
          <Icon name="x" size={12} />
        </button>
      {/if}
    </div>
    {#if filteredGroups.length === 0}
      {@const emptyMsg = `No matching shortcuts for “${query.trim()}”.`}
      <p class="sc-empty" use:announceShown={emptyMsg}>{emptyMsg}</p>
    {:else}
      <div class="sc-grid">
        {#each filteredGroups as group (group.category)}
          <section class="sc-group">
            <h3 class="sc-cat">{group.category}</h3>
            {#each group.bindings as b (b.keys + b.label)}
              <div class="sc-row">
                <span class="sc-label">{b.label}</span>
                <span class="sc-keys">
                  {#each shortcutChips(b.keys) as c, i (i)}{#if c.kind === 'sep'}<span
                        class="sc-sep">{c.text}</span
                      >{:else}<kbd>{c.text}</kbd>{/if}{/each}
                </span>
              </div>
            {/each}
          </section>
        {/each}
      </div>
    {/if}
  </Modal>
{/if}

<style>
  .sc-search {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    margin-bottom: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .sc-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .sc-search-input {
    flex: 1;
    min-width: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-m);
    outline: none;
  }
  .sc-clear {
    flex-shrink: 0;
  }
  .sc-empty {
    margin: 24px 0;
    text-align: center;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sc-grid {
    padding-top: 6px;
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 4px 28px;
    align-content: start;
  }
  @media (max-width: 640px) {
    .sc-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .sc-group {
    break-inside: avoid;
    margin-bottom: 10px;
  }
  .sc-cat {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .sc-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 2px 0;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .sc-label {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .sc-keys {
    direction: ltr;
    max-inline-size: 55%;
    flex-wrap: wrap;
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .sc-sep {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  kbd {
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 1px 4px;
    white-space: nowrap;
  }
</style>
