<script lang="ts">
  import { tick } from 'svelte';
  import { ui } from '../../lib/stores/ui.svelte';
  import { announce } from '../../lib/announce.svelte';
  import type { SidebarModule } from '../../lib/sidebar';

  let { modules }: { modules: SidebarModule[] } = $props();
  const presets = [
    { label: 'Write code', ids: ['threads', 'ide', 'git', 'agents', 'connections'] },
    { label: 'Investigate a deployment', ids: ['git', 'ci', 'containers', 'kubernetes', 'aws', 'connections'] },
    { label: 'Plan and review', ids: ['home', 'threads', 'git', 'vault', 'workflows', 'design'] },
  ];
  let chosen = $state('');
  let original = $state.raw<{ hidden: string[]; favorites: string[] } | null>(null);
  let select: HTMLSelectElement;
  const preview = $derived((presets.find(p => p.label === chosen)?.ids ?? [])
    .flatMap(id => modules.filter(m => m.id === id)));
  const available = $derived(new Set(modules.map(m => m.id)));

  function setLayout(hidden: string[], favorites: string[]): void {
    const wanted = new Set(hidden);
    for (const id of available) if (wanted.has(id) !== ui.sidebarHidden.includes(id)) ui.toggleSidebarHidden(id);
    ui.setSidebarFavorites([...favorites.filter(id => available.has(id)), ...ui.sidebarFavorites.filter(id => !available.has(id))]);
    chosen = '';
    void tick().then(() => select.focus());
  }
  function apply(): void {
    original = { hidden: [...ui.sidebarHidden], favorites: [...ui.sidebarFavorites] };
    const ids = preview.map(m => m.id);
    setLayout([...available].filter(id => !ids.includes(id)), ids);
    announce('Sidebar preset applied. Undo is available here.');
  }
  function undo(): void {
    if (!original) return;
    setLayout(original.hidden, original.favorites);
    original = null;
    announce('Previous sidebar restored.');
  }
</script>

<div class="presets">
  <select class="input" bind:this={select} bind:value={chosen} aria-label="Preview a sidebar preset">
    <option value="">Preview a preset…</option>
    {#each presets as preset}
      <option value={preset.label}>{preset.label}</option>
    {/each}
  </select>
  {#if original}<button class="btn small" onclick={undo}>Undo preset</button>{/if}
  {#if chosen}
    <div class="preview">
      {#if preview.length}
        <strong>Favorites</strong>
        <ol>{#each preview as m}<li><bdi>{m.label}</bdi></li>{/each}</ol>
        Other pages will be hidden. Search for “hidden” in Commands to open them.
      {:else}
        None of these pages are available to this account.
      {/if}
    </div>
    <button class="btn small" disabled={!preview.length} onclick={apply}>Apply preset</button>
    <button class="btn small ghost" onclick={() => { chosen = ''; select.focus(); }}>Cancel</button>
  {/if}
</div>

<style>
  .presets { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-block: 12px; }
  select { inline-size: auto; max-inline-size: 100%; }
  .preview { flex: 1 0 100%; font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  ol { margin-block: 6px; padding-inline-start: 20px; color: var(--text); line-height: 1.6; }
</style>
