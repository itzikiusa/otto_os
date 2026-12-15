<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import { browserBookmarks, shortHostLabel } from './bookmarks.svelte';
  import { browser } from '../../lib/stores/browser.svelte';

  let { pick, browse, navigate, live }: {
    pick: () => void; browse: () => void; navigate: (url: string) => void; live: boolean;
  } = $props();
</script>

<div class="start">
  <section aria-label="New tab">
    <h2>Open a page</h2>
    <p>Enter a website or a file path above. {live ? 'Websites open in Live view.' : 'Websites open in Reader view.'}</p>
    <div class="choices">
      <button onclick={browse}>
        <Icon name="folder" size={24} />
        <span>{nativeBrowserAvailable ? 'Browse this Mac' : 'Connected Mac'}<small>Browse folders and open a file</small></span>
      </button>
      <button onclick={pick}>
        <Icon name="file" size={24} />
        <span>This device<small>Preview a file without uploading</small></span>
      </button>
    </div>
    {#if browserBookmarks.items.length}
      <h3>Bookmarks</h3>
      <div class="choices">
        {#each browserBookmarks.items as b (b.url)}
          <button title={b.url} onclick={() => navigate(b.url)}><Icon name="star" /><span>{b.title}<small>{shortHostLabel(b.url)}</small></span></button>
        {/each}
      </div>
    {/if}
    {#if browser.tabs.length}
      <h3>Open tabs</h3>
      {#each browser.tabs as tab (tab.id)}
        <button class="recent" title={tab.url} onclick={() => browser.select(tab.id)}>
          <Icon name={tab.mode === 'live' ? 'globe' : 'file'} />
          <span>{tab.title || tab.url}<small>{shortHostLabel(tab.url)}</small></span>
        </button>
      {/each}
    {/if}
  </section>
</div>

<style>
  .start { flex: 1; min-block-size: 0; overflow: auto; padding: clamp(16px, 6%, 64px) 16px; }
  section { margin-inline: auto; max-inline-size: 640px; }
  h2 { font-size: var(--fs-2xl); margin: 0; letter-spacing: -0.01em; }
  h3 { font-size: var(--fs-m); margin: 24px 0 8px; }
  p { margin: 6px 0 20px; color: var(--text-dim); font-size: var(--fs-m); }
  .choices { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 240px), 1fr)); gap: 10px; }
  button {
    display: flex; gap: 12px; align-items: center; min-inline-size: 0; text-align: start;
    padding: 16px; border-radius: var(--radius-m); cursor: pointer;
    background: var(--surface); border: 1px solid var(--border); color: var(--accent-text);
  }
  .recent { padding: 10px 8px; inline-size: 100%; border-color: transparent; background: transparent; color: var(--text-dim); }
  button:hover, button:focus-visible { background: var(--accent-soft); }
  span { min-inline-size: 0; overflow-wrap: anywhere; font: 600 var(--fs-m) var(--font-ui); color: var(--text); }
  small { display: block; margin-block-start: 4px; font-size: var(--fs-s); color: var(--text-dim); font-weight: 400; }
</style>
