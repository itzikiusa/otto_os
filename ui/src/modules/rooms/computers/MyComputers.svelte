<script lang="ts">
  // Your other Macs, first on the Rooms page: how each one is, in one line, and
  // one click to what you used there last.
  import { onMount } from 'svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import RelTime from '../../../lib/components/RelTime.svelte';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import type { RemoteComputer } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { isDesktopApp } from '../../../lib/desktop';
  import { nativeScreenAvailable } from '../../../lib/nativeScreen';
  import { usePagePoll } from '../../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { router } from '../../../lib/router.svelte';
  import { phoneDevice } from '../../../lib/stores/phoneDevice.svelte';
  import { toastError } from '../../../lib/toastError';
  import AddMac from './AddMac.svelte';
  import { computerRoute, computers, openComputer, remembered } from './computers.svelte';
  import { computerLine, type Shown } from './model';

  let adding = $state(false);
  let opening = $state('');
  let checking = $state('');

  const refresh = (): Promise<boolean> => computers.load();
  // Not an effect: load() reads the list it then replaces.
  onMount(() => { void refresh(); });
  useResourceSync({ kinds: ['remote_work'], refetch: refresh });
  usePagePoll(refresh, 30_000);

  const onPhone = $derived(phoneDevice.isPairedPhone);
  const rows = $derived(computers.list.map((c) => ({ c, line: computerLine(c), recent: remembered(c.id).recent })));

  async function open(c: RemoteComputer, target?: Shown): Promise<void> {
    if (opening) return;
    opening = c.id;
    try {
      await openComputer(c.id, c.name, target);
    } catch (e) {
      toastError(`Couldn’t open ${c.name}`, e);
    } finally {
      opening = '';
    }
  }
  async function check(c: RemoteComputer): Promise<void> {
    checking = c.id;
    await refresh();
    checking = '';
  }
  async function change(c: RemoteComputer, what: 'name' | 'address'): Promise<void> {
    const value = await confirmer.promptText(
      what === 'name' ? 'Only you see this name.' : 'Otto still checks that the same Mac answers there.',
      { title: what === 'name' ? `Rename ${c.name}` : `Address of ${c.name}`, confirmLabel: 'Save', initial: c[what] });
    if (!value || value === c[what]) return;
    try {
      await remoteWorkApi.changeComputer(c.id, what === 'name' ? { name: value } : { address: value });
    } catch (e) {
      toastError(`Couldn’t change the ${what}`, e);
    }
    await refresh();
  }
  async function remove(c: RemoteComputer): Promise<void> {
    const ok = await confirmer.ask(
      `You can’t open ${c.name} or run commands on it from here any more. To use it again, add it with a new code.`,
      { title: `Remove ${c.name}?`, confirmLabel: 'Remove', danger: true });
    if (!ok) return;
    try {
      await computers.remove(c.id);
    } catch (e) {
      toastError(`Couldn’t remove ${c.name}`, e);
    }
  }
  function menu(e: MouseEvent, c: RemoteComputer, openable: boolean): void {
    const items: MenuItem[] = [];
    if (isDesktopApp && openable && nativeScreenAvailable) {
      items.push({ label: 'Open in this window', icon: 'ide', action: () => router.go(computerRoute(c.id)) }, { separator: true });
    }
    items.push(
      { label: 'Rename…', icon: 'edit', action: () => void change(c, 'name') },
      { label: 'Change address…', icon: 'link', action: () => void change(c, 'address') },
      { separator: true },
      { label: 'Remove…', icon: 'trash', danger: true, action: () => void remove(c) },
    );
    ctxMenu.show(e, items);
  }
</script>

<section aria-labelledby="my-computers" data-testid="my-computers">
  <div class="top">
    <h2 id="my-computers">My computers</h2>
    {#if !onPhone}<button type="button" class="btn small" onclick={() => (adding = true)}>Add a Mac…</button>{/if}
  </div>
  {#if computers.list.length && !isDesktopApp}
    <p class="about" data-testid="needs-app">To open one, use the Otto app on your Mac.</p>
  {/if}
  <LoadState what="your computers" variant="compact" loading={computers.loading} error={computers.error} empty={!computers.list.length} onretry={() => void refresh()} rows={2}>
    {#snippet emptyView()}<p class="about">Use your other Mac from here: its screens, its apps, your mouse and keyboard.</p>{/snippet}
    <ul aria-label="My computers">
      {#each rows as { c, line, recent } (c.id)}
        {@const openable = line.action === 'open' || line.action === 'take_over'}
        <li data-testid="computer-row" data-state={line.key}>
          <span class="glyph"><Icon name="ide" size={16} /></span>
          <div class="who">
            <span class="name">{c.name} <Badge tone={line.tone} label={line.label} dot={line.tone === 'ok'} /></span>
            {#if line.hint || (line.key === 'offline' && c.last_seen_at)}
              <span class="about">{line.hint}{#if line.key === 'offline' && c.last_seen_at}{' '}Last seen <RelTime iso={c.last_seen_at} long />.{/if}</span>
            {/if}
          </div>
          <div class="do">
            {#if isDesktopApp && openable}
              {#each recent as t (t.id)}
                <button type="button" class="btn small ghost recent" disabled={!!opening} title="Open {t.name} of {c.name}" onclick={() => void open(c, t)}>{t.name}</button>
              {/each}
              <button type="button" class="btn" disabled={!!opening} aria-label="Open {c.name}" onclick={() => void open(c)}>{opening === c.id ? 'Opening…' : 'Open'}</button>
            {:else if line.action === 'add' && !onPhone}
              <button type="button" class="btn" onclick={() => (adding = true)} aria-label="Add {c.name} again">Add again…</button>
            {:else if line.action === 'again'}
              <button type="button" class="btn" disabled={!!checking} onclick={() => void check(c)} aria-label="Check {c.name} again">{checking === c.id ? 'Checking…' : 'Check again'}</button>
            {/if}
            {#if !onPhone}
              <button type="button" class="icon-btn" aria-label="More for {c.name}" title="More" aria-haspopup="menu" onclick={(e) => menu(e, c, openable)}><Icon name="more" size={14} /></button>
            {/if}
          </div>
        </li>
      {/each}
    </ul>
  </LoadState>
</section>
{#if adding}<AddMac onclose={() => { adding = false; void refresh(); }} onadded={() => { adding = false; void refresh(); }} />{/if}

<style>
  section { display: flex; flex-direction: column; gap: var(--sp-4); }
  .top { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-4); }
  h2 { margin: 0; font-size: var(--fs-l); }
  ul { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); }
  li { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-4) var(--sp-5); padding: var(--sp-5) var(--sp-6); }
  li + li { border-block-start: 1px solid var(--separator); }
  .glyph { flex: none; display: inline-flex; color: var(--text-dim); }
  .who { flex: 1 1 220px; display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; overflow-wrap: anywhere; }
  .name { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-4); font-size: var(--fs-m); font-weight: 600; }
  .about { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .do { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); min-inline-size: 0; }
  .recent { max-inline-size: 180px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  @media (pointer: coarse) { .do button { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); } }
</style>
