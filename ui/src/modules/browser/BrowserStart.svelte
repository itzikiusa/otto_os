<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import { nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import { browserBookmarks, shortHostLabel } from './bookmarks.svelte';
  import { browser } from '../../lib/stores/browser.svelte';
  import { withoutLogin } from '../../lib/webAddress';

  let { pick, browse, navigate, live, isPrivate = false }: {
    pick: () => void; browse: () => void; navigate: (url: string) => void; live: boolean;
    /** The next address opens in a private tab. */
    isPrivate?: boolean;
  } = $props();
</script>

<div class="start">
  <section aria-label="New tab">
    {#if isPrivate}
      <h2><Icon name="eyeOff" size={24} /> Private tab</h2>
      <p>Enter a website above. Otto keeps no history, cookies, sign-ins or marks of this tab, does not share it with agents and does not restore it. Sites, your employer and your network can still see the visit. Downloads stay in your Downloads folder.</p>
    {:else}
      <h2>Open a page</h2>
      <p>Enter a website or a file path above. {live ? 'Websites open as full pages.' : 'Websites open in Reader view.'}</p>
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
          <button title={withoutLogin(b.url)} onclick={() => navigate(b.url)}><Icon name="star" /><span>{b.title}<small>{shortHostLabel(b.url)}</small></span></button>
        {/each}
      </div>
    {/if}
    {#if browser.tabs.length}
      <h3>Open tabs</h3>
      {#each browser.tabs as tab (tab.id)}
        <button class="recent" title={withoutLogin(tab.url)} onclick={() => browser.select(tab.id)}>
          <Icon name={tab.mode === 'live' ? 'globe' : 'file'} />
          <span>{withoutLogin(tab.title || tab.url)}<small>{shortHostLabel(tab.url)}</small></span>
        </button>
      {/each}
    {/if}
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
