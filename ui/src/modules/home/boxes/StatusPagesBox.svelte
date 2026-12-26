<script lang="ts">
  // Status pages: one pinned page at a time — an HTML file on the daemon's Mac
  // or a web address — published by an agent (otto.browser_publish_status_page)
  // or pinned here. A file is served through a ticket and follows its writes.
  // Either way the page is a sandboxed frame: it cannot reach Otto.
  import { untrack } from 'svelte';
  import { baseUrl } from '../../../lib/api/client';
  import * as browserApi from '../../../lib/api/browser';
  import type { StatusPageItem, StatusPageView } from '../../../lib/api/types';
  import { buildBrowserDeepLink } from '../../../lib/browserDeepLink';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import PageFrame from '../../../lib/components/PageFrame.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { router } from '../../../lib/router.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { browser } from '../../../lib/stores/browser.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { toastError } from '../../../lib/toastError';
  import { home, type HomeBox } from '../home.svelte';
  import { freshness, poll, type Poller } from './poll';
  import PinPageModal from './PinPageModal.svelte';

  interface Props { box: HomeBox; viewId: string; zoomed: boolean; tick: number; active?: boolean }
  let { box, viewId, tick, active = true }: Props = $props();

  const EVERY_MS = 5_000;
  /** A ticket lasts half a day; ask for a fresh one well before. */
  const RENEW_MS = 5 * 3_600_000;

  let pages = $state.raw<StatusPageItem[]>([]);
  let owner = $state('');
  let loading = $state(true);
  let error = $state('');
  let view = $state.raw<{ id: string; at: number; page: StatusPageView } | null>(null);
  let viewError = $state('');
  let adding = $state(false);
  const mayEdit = $derived(auth.can('browser', 'edit'));
  // The one chosen here, else the newest: an agent's page shows by itself.
  const current = $derived(pages.find((p) => p.id === box.config.page) ?? pages.at(-1) ?? null);
  const shown = $derived(view && view.id === current?.id ? view.page : null);

  let seq = 0;
  async function load(signal?: AbortSignal): Promise<boolean> {
    const wid = ws.currentId;
    if (!wid) return false;
    const mine = ++seq;
    if (owner !== wid) { pages = []; view = null; loading = true; error = ''; owner = wid; }
    try {
      const next = await browserApi.listStatusPages(wid, signal);
      if (signal?.aborted || mine !== seq) return false;
      if (JSON.stringify(next) !== JSON.stringify(pages)) pages = next;
      error = '';
      return true;
    } catch (e) {
      if (signal?.aborted) return false;
      if (mine === seq) error = loadErrorText(e);
      return false;
    } finally {
      if (mine === seq) loading = false;
    }
  }

  let poller: Poller | null = null;
  const fresh = freshness(load);
  $effect(() => {
    const key = ws.currentId ?? '';
    if (!active || !key) return;
    poller = poll(fresh.run, EVERY_MS, fresh.start(key, EVERY_MS));
    return () => poller?.stop();
  });
  let seenTick = untrack(() => tick);
  $effect(() => {
    if (tick === seenTick) return;
    seenTick = tick;
    untrack(() => { view = null; poller?.now(); });
  });
  useResourceSync({ kinds: ['status_page'], refetch: () => poller?.now({ background: true }) });

  // What the frame may load: asked again when the file changed.
  let viewSeq = 0;
  $effect(() => {
    const page = current;
    const had = view;
    if (!page || !active || page.state !== 'ready') return;
    if (had?.id === page.id && had.page.version === page.version && Date.now() - had.at < RENEW_MS) return;
    void untrack(() => ask(page.id, page.version));
  });
  async function ask(id: string, version: string | null): Promise<void> {
    const mine = ++viewSeq;
    viewError = '';
    try {
      const got = await browserApi.viewStatusPage(id);
      // The list says which version this answers, so one write asks once.
      if (mine === viewSeq) view = { id, at: Date.now(), page: { ...got, version } };
    } catch (e) {
      if (mine === viewSeq) viewError = loadErrorText(e);
    }
  }

  function openPage(p: StatusPageItem): void {
    if (p.kind === 'file') {
      browser.fileRequest = { path: p.target }; // in memory: a path belongs in no address
      router.go('browser');
    } else {
      location.hash = buildBrowserDeepLink({ url: p.target });
    }
  }
  function choose(id: string): void { home.updateBoxConfig(viewId, box.id, { page: id }); }
  async function remove(p: StatusPageItem): Promise<void> {
    const ok = await confirmer.ask(`“${p.title}” leaves Home for everyone in this workspace. ${p.kind === 'file' ? 'The file stays where it is.' : 'The site is not affected.'}`, {
      title: 'Remove this status page?', confirmLabel: 'Remove', danger: true,
    });
    if (!ok) return;
    try {
      await browserApi.unpinStatusPage(p.id);
      pages = pages.filter((x) => x.id !== p.id);
    } catch (e) { toastError('Couldn’t remove the page', e); }
  }
  function pick(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, pages.map((p): MenuItem => ({
      label: p.title, checked: p.id === current?.id, hint: p.state === 'missing' ? 'Missing' : p.publisher_name, action: () => choose(p.id),
    })), { filter: pages.length > 8, filterPlaceholder: 'Filter pages…' });
  }
  function more(e: MouseEvent): void {
    const p = current;
    ctxMenu.show(e, [
      ...(mayEdit ? [{ label: 'Pin a page…', icon: 'plus', action: () => { adding = true; } }] : []),
      ...(p && mayEdit ? [{ separator: true }, { label: 'Remove this page…', icon: 'trash', danger: true, action: () => void remove(p) }] : []),
    ]);
  }
</script>

<div class="status">
  {#if current}
    <div class="bar">
      {#if pages.length > 1}
        <button type="button" class="pick" aria-haspopup="menu" title="Choose a page" onclick={pick}>
          <span class="name" dir="auto">{current.title}</span><Icon name="chevronDown" size={12} />
        </button>
      {:else}<span class="pick"><span class="name" dir="auto">{current.title}</span></span>{/if}
      <span class="by" title="{current.publisher === 'agent' ? 'Published by the agent' : 'Pinned by'} {current.publisher_name}">
        <Icon name={current.publisher === 'agent' ? 'assistant' : 'user'} size={12} /><span class="who" dir="auto">{current.publisher_name}</span> · <RelTime iso={current.updated_at} />
      </span>
      <button type="button" class="icon-btn" aria-label="Open in Browser" title="Open in Browser" onclick={() => openPage(current)}><Icon name="external" size={14} /></button>
      {#if mayEdit}<button type="button" class="icon-btn" aria-label="Status page options" title="Status page options" aria-haspopup="menu" onclick={more}><Icon name="more" size={14} /></button>{/if}
    </div>
  {/if}
  <LoadState what="status pages" variant="compact" {loading} {error} empty={!current} onretry={() => poller?.now()}>
    {#snippet emptyView()}
      <EmptyState icon="layout" title="No status pages yet" body="Pin an HTML file or an address, or ask an agent to publish one."
        actionLabel={mayEdit ? 'Pin a page' : undefined} onaction={mayEdit ? () => { adding = true; } : undefined} />
    {/snippet}
  </LoadState>
  {#if current}
    {#if current.state === 'missing'}
      <EmptyState icon="file" title="The file is gone" body={`${current.target}\nThe page shows again when the file returns.`} />
    {:else if current.state === 'refused'}
      <EmptyState icon="lock" title="You can’t open this file" body="Your account may not read files in its folder. Ask an Otto admin for access." />
    {:else if viewError && !shown}
      <LoadState what="this page" variant="compact" error={viewError} empty onretry={() => void ask(current.id, current.version)} />
    {:else if shown?.embed === 'refused'}
      <EmptyState icon="globe" title="This site does not show inside other pages" body="Open it in the Browser instead." actionLabel="Open in Browser" onaction={() => openPage(current)} />
    {:else if shown}
      {#if shown.modules}
        <Notice tone="warn" title="This page may stay blank here" testid="status-modules" action={{ label: 'Open in Browser', onclick: () => openPage(current) }}>
          It loads its scripts as modules, and those do not run on Home.
        </Notice>
      {/if}
      <div class="frame">
        <PageFrame src={current.kind === 'file' ? `${baseUrl()}${shown.url}` : shown.url} version={shown.version} origin={current.kind === 'url'} title={current.title} testid="status-page" />
      </div>
    {:else}
      <LoadState what="this page" variant="compact" loading empty />
    {/if}
  {/if}
</div>

{#if adding && ws.currentId}
  <PinPageModal workspaceId={ws.currentId} onclose={() => { adding = false; }} onpinned={(p) => {
    adding = false;
    pages = [...pages.filter((x) => x.id !== p.id), p];
    choose(p.id);
  }} />
{/if}

<style>
  .status { display: flex; flex-direction: column; gap: var(--sp-3); min-block-size: 0; }
  .bar { flex: none; display: flex; align-items: center; gap: var(--sp-3); min-inline-size: 0; }
  .pick {
    flex: 0 1 auto; min-inline-size: 0; display: inline-flex; align-items: center; gap: var(--sp-2); padding: var(--sp-1) 0;
    border: 0; background: none; color: var(--text); font: 600 var(--fs-s) var(--font-ui);
  }
  button.pick { cursor: pointer; padding-inline: var(--sp-3); margin-inline-start: calc(-1 * var(--sp-3)); border-radius: var(--radius-s); }
  button.pick:hover { background: var(--hover); }
  .name, .who { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .by { flex: 1 2 0; min-inline-size: 0; display: flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-s); color: var(--text-dim); white-space: nowrap; overflow: hidden; }
  .frame { flex: 1; min-block-size: 160px; display: flex; border: 1px solid var(--separator); border-radius: var(--radius-m); overflow: hidden; }
  @media (pointer: coarse) { button.pick, .bar > :global(.icon-btn) { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); } }
</style>
