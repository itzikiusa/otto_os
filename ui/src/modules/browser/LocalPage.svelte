<script lang="ts">
  // A local HTML file as a normal page: scripts, files beside it and network.
  // On this Mac WebKit reads it from disk, confined to its folder, in a store
  // of its own. Elsewhere the daemon serves it to an isolated frame through a
  // ticket that ends with the person's access (docs/contracts/api.md, "Local
  // pages"). Either way it follows the file and cannot reach Otto.
  import { baseUrl } from '../../lib/api/client';
  import * as browserApi from '../../lib/api/browser';
  import type { BrowserFileTicket } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import PageFrame from '../../lib/components/PageFrame.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { nativeBrowserAvailable, type FileAlone, type Rect } from '../../lib/nativeBrowser';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { localPath } from './localFile';
  import { localPages } from './localPages.svelte';
  import NativePage from './native/NativePage.svelte';
  import { nativePages } from './native/pages.svelte';

  interface Props {
    id: string;
    path: string;
    name: string;
    /** Bumped by the toolbar's Reload. */
    revision: number;
    openFile: (path: string) => void;
    onclosed: () => void;
    onaddress: () => void;
  }
  let { id, path, name, revision, openFile, onclosed, onaddress }: Props = $props();
  const pageActive = usePageActive();

  /** What the person said about this very file (localPages.svelte.ts). */
  const say = $derived(localPages.get(id, path));
  const neighbours = $derived(say.folder);

  // ── On this Mac ─────────────────────────────────────────────────────────
  let native = $state<ReturnType<typeof NativePage> | null>(null);
  let alone = $state<FileAlone | null>(null);
  export function openFind(): void { native?.openFind(); }
  async function present(rect: Rect): Promise<void> {
    const asked = path;
    const at = await nativePages.showFile(id, asked, rect, neighbours);
    if (at && asked === path) alone = at.alone;
  }

  // ── Anywhere else ───────────────────────────────────────────────────────
  let ticket = $state.raw<BrowserFileTicket | null>(null);
  let error = $state('');
  let loading = $state(!nativeBrowserAvailable);
  let retry = $state(0);
  $effect(() => {
    if (nativeBrowserAvailable) return;
    let file = path;
    const folder = neighbours;
    void revision; void retry;
    try { file = localPath(path); } catch (e) { error = loadErrorText(e); loading = false; return; }
    loading = true;
    // The same question again keeps the ticket alive and says whether the file
    // changed; the daemon answers with the same address. Pauses while the page
    // is hidden and revalidates seamlessly on return without reloading the frame.
    let refreshFailures = 0;
    const poll = pagePollWhileVisible(async (signal) => {
      try {
        const next = await browserApi.fileTicket(file, folder, signal);
        if (next.url !== ticket?.url || next.version !== ticket?.version) ticket = next;
        refreshFailures = 0;
        error = '';
        return true;
      } catch (e) {
        if (signal?.aborted) return false;
        // Avoid flashing a stale-error bar (which shifts the frame down and up)
        // on a single transient save/network hiccup once the page is already shown.
        if (!ticket || ++refreshFailures >= 2) error = loadErrorText(e);
        return false;
      } finally {
        if (!signal?.aborted) loading = false;
      }
    }, { ms: 3000 }, pageActive);
    return () => poll.stop();
  });
</script>

{#snippet shownAlone(why: FileAlone | null)}
  {#if why && !say.told && why !== 'wide'}
    <Notice tone="info" title={why === 'downloaded' ? 'This file came from the internet' : 'This page is in a shared folder'} testid="page-alone"
      action={{ label: 'Allow its folder', onclick: () => localPages.set(id, path, { folder: true }) }} ondismiss={() => localPages.set(id, path, { told: true })}>
      It can use the network, but not the files beside it. Allow them only if you trust the page.
    </Notice>
  {:else if why === 'wide' && !say.told}
    <Notice tone="info" title="This page is shown alone" testid="page-alone" ondismiss={() => localPages.set(id, path, { told: true })}>
      Its folder is too broad to open to a page. Move it to a folder of its own to let it load files beside it.
    </Notice>
  {/if}
{/snippet}

{#if nativeBrowserAvailable}
  {@render shownAlone(alone)}
  <NativePage bind:this={native} {id} address="{path}:{neighbours}" {present} label={name} host={{
    openFile, closed: onclosed, chord: (chord) => { if (chord === 'address') onaddress(); },
  }} />
{:else}
    <LoadState what="this page" variant="page" {loading} {error} empty={!ticket} onretry={() => { retry++; loading = true; error = ''; }}>
      {#if ticket}
        {@render shownAlone(ticket.alone)}
        {#if ticket.modules && !say.toldModules}
          <Notice tone="warn" title="This page may stay blank here" testid="page-modules" ondismiss={() => localPages.set(id, path, { toldModules: true })}>
            It loads its scripts as modules, and those run only in the Otto app on the Mac that has the file.
          </Notice>
        {/if}
        <PageFrame src="{baseUrl()}{ticket.url}" version="{ticket.version ?? ''}:{revision}" title={name} testid="local-page" />
      {/if}
    </LoadState>
{/if}
