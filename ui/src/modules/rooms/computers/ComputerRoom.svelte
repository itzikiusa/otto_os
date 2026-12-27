<script lang="ts">
  // One of your other Macs: its screens and apps as tabs, its picture below. The
  // picture is a native view, so whatever has to be said while it shows is said
  // in the header or above it, never in a toast behind it.
  import { onMount, tick, untrack } from 'svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon, { type IconName } from '../../../lib/components/Icon.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import { announce, announceEdge } from '../../../lib/announce.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { closePopoutWindow, isDesktopApp, isPopout } from '../../../lib/desktop';
  import { loadErrorText } from '../../../lib/loadError';
  import { remoteWorkApi } from '../../../lib/api/remoteWork';
  import { nativeScreen, nativeScreenAvailable, type SentShortcut } from '../../../lib/nativeScreen';
  import { router } from '../../../lib/router.svelte';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { ui } from '../../../lib/stores/ui.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import AddMac from './AddMac.svelte';
  import ComputerDetails from './ComputerDetails.svelte';
  import ComputerTabs from './ComputerTabs.svelte';
  import { askKey, computerRoute, moveKey, OpenComputer, openComputer } from './computers.svelte';
  import { keyChord, NO_NETWORK, overlaps, SHARPNESS, statsLine, viewOnlyHint } from './model';
  import ScreenPlace from './ScreenPlace.svelte';

  /** Mounted anew for each computer. */
  let { computerId }: { computerId: string } = $props();
  const pageActive = usePageActive();

  let rootEl = $state<HTMLDivElement | null>(null);
  let place = $state<ReturnType<typeof ScreenPlace> | null>(null);
  const room = untrack(() => new OpenComputer(computerId, () => place?.rect() ?? null, windowChord));

  let details = $state(false);
  let adding = $state(false);
  let slow = $state(false);
  /** An action that failed. */
  let failure = $state('');
  let lookNoticed = $state(false);
  let openError = $state('');

  const name = $derived(room.name || 'your other Mac');
  const live = $derived(room.phase === 'live');
  /** Connected, and the other Mac says why it shows nothing. */
  const blank = $derived(live && !!room.blank);
  const blankTitle = $derived(
    room.state?.locked ? `${name} is locked` : room.choices.length ? 'Choose an app' : `No picture from ${name}`);
  /** Until the first picture, while hidden in another sidebar tab, and while it is gone, the words here are on top. */
  const covered = $derived(!pageActive() || ui.overlayOpen || ctxMenu.open || blank || room.noNetwork || !live);
  const tabName = $derived([...room.screens, ...room.apps].find((t) => t.id === room.tab)?.name ?? '');
  const status = $derived.by(() => {
    if (!nativeScreenAvailable || room.phase === 'closed') return '';
    if (room.phase === 'waiting' || room.silent) return 'Reconnecting…';
    if (!live || !room.state) return 'Connecting…';
    if (room.state.paused) return 'Paused while someone uses it there';
    if (room.state.locked) return 'Locked';
    if (blank) return 'No picture';
    return statsLine(room.stats, room.path) || 'Connected';
  });

  onMount(() => {
    if (!nativeScreenAvailable) return;
    let gone = false;
    let stop = (): void => {};
    // Listening comes first: the view reports from the moment it opens.
    nativeScreen.onEvent((session, event) => room.hear(session, event)).then(
      (unlisten) => {
        if (gone) return unlisten();
        stop = unlisten;
        void room.connect();
      },
      (e: unknown) => { if (!gone) room.broken(loadErrorText(e)); },
    );
    const asked = (e: StorageEvent): void => {
      if (e.key === askKey(room.id)) room.asked(e.newValue);
      else if (e.key === moveKey(room.id) && e.newValue) void giveUp();
    };
    const bye = (): void => room.leave();
    window.addEventListener('storage', asked);
    window.addEventListener('pagehide', bye);
    window.addEventListener('keydown', onkey, true);
    return () => {
      gone = true;
      stop();
      room.leave();
      window.removeEventListener('storage', asked);
      window.removeEventListener('pagehide', bye);
      window.removeEventListener('keydown', onkey, true);
    };
  });

  // A toast stands in the corner of the window, where the picture paints over
  // it. Then its words come above the picture, which does not stop for them.
  const toast = $derived(toasts.toasts.at(-1));
  let behind = $state(false);
  $effect(() => {
    if (!toast) { behind = false; return; }
    if (covered) return; // seen where it is
    let gone = false;
    void tick().then(() => {
      const corner = document.querySelector('.toasts')?.getBoundingClientRect(), picture = rootEl?.querySelector('.stage')?.getBoundingClientRect();
      if (!gone) behind = !!corner && !!picture && overlaps(corner, picture);
    });
    return () => { gone = true; };
  });

  async function allowGrab(): Promise<void> {
    failure = '';
    try {
      await nativeScreen.askShortcuts();
    } catch (e) {
      failure = `Couldn’t open System Settings. ${loadErrorText(e)}`;
    }
  }
  async function allowNetwork(): Promise<void> {
    failure = '';
    try {
      await remoteWorkApi.askControl('network');
    } catch (e) {
      failure = `Couldn’t open System Settings. ${loadErrorText(e)}`;
    }
  }

  // Its Otto may have to open first: say so when it takes a moment.
  $effect(() => {
    if (room.phase !== 'opening') { slow = false; return; }
    const t = setTimeout(() => (slow = true), 3000);
    return () => clearTimeout(t);
  });

  const say = announceEdge();
  $effect(() => {
    if (room.noNetwork && room.phase !== 'closed') say(`${NO_NETWORK.label}. ${NO_NETWORK.hint}`);
    else if (room.phase === 'waiting' || room.silent) say(`Reconnecting to ${name}`);
    // An error card speaks for itself.
    else if (room.phase === 'closed' && room.problem) { if (room.problem.tone !== 'bad') say(`${room.problem.label}. ${room.problem.hint}`); }
    else if (blank) say(`${blankTitle}. ${room.blank}`);
    else if (live && tabName) say(`Showing ${tabName} of ${name}`);
  });

  /** The keyboard goes back to the other Mac once its picture is on screen. */
  function keyboard(): void {
    room.wantsKeyboard = true;
    place?.giveKeyboard();
  }
  function picked(): void {
    // Moving along the tabs with the arrow keys must not lose the tabs.
    if (!document.activeElement?.matches('[role="tab"]:focus-visible')) keyboard();
  }

  function onkey(e: KeyboardEvent): void {
    const chord = keyChord(e);
    if (!chord || covered) return;
    e.preventDefault();
    e.stopPropagation();
    room.chord(chord);
  }
  function windowChord(chord: 'leave' | 'fullscreen'): void {
    if (chord === 'fullscreen') { void fullscreen(); return; }
    rootEl?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"], [data-testid="page-header"] button')?.focus();
    announce('The keyboard is with Otto. Click the picture to use the other Mac.');
  }
  async function fullscreen(): Promise<void> {
    if (!room.view) return;
    failure = '';
    try {
      await nativeScreen.fullscreen(room.view);
      keyboard();
    } catch {
      failure = 'Couldn’t switch to full screen. Use the green button in the corner of the window.';
    }
  }

  const SENT: readonly { label: string; hint: string; icon: IconName; id: SentShortcut }[] = [
    { label: 'Lock Screen', hint: '⌃⌘Q', icon: 'lock', id: 'lock' },
    { label: 'Spotlight', hint: '⌘Space', icon: 'search', id: 'spotlight' },
    { label: 'Switch App', hint: '⌘⇥', icon: 'layers', id: 'switch_app' },
    { label: 'Mission Control', hint: '⌃↑', icon: 'grid', id: 'mission_control' },
    { label: 'Force Quit', hint: '⌥⌘⎋', icon: 'stop', id: 'force_quit' },
  ];
  function sendMenu(e: MouseEvent & { currentTarget: HTMLElement }): void {
    ctxMenu.showAt(e.currentTarget, SENT.map((s) => ({
      label: s.label, hint: s.hint, icon: s.icon, action: () => void send(s.id),
    })), { align: 'end' });
  }
  async function send(id: SentShortcut): Promise<void> {
    failure = '';
    const why = await room.send(id);
    if (why) failure = `Couldn’t send it. ${why}`;
    else keyboard();
  }

  function menu(): MenuItem[] {
    if (!nativeScreenAvailable) return [];
    const k = room.kept;
    return [
      { label: 'Send all shortcuts', checked: k.allShortcuts, disabled: room.looking,
        title: '⌘Tab, ⌘Space and others go to the other Mac while you use it',
        action: () => { room.set({ allShortcuts: !k.allShortcuts }); keyboard(); } },
      { label: 'Sharpness', icon: 'eye', children: SHARPNESS.map((s) => ({
        label: s.label, hint: s.hint, checked: k.sharpness === s.id,
        action: () => { room.set({ sharpness: s.id }); keyboard(); },
      })) },
      { label: 'Actual size', checked: k.actual, title: 'One pixel there is one pixel here',
        action: () => { room.set({ actual: !k.actual }); keyboard(); } },
      { label: 'View only', checked: room.looking, disabled: room.barred,
        action: () => { room.setViewOnly(!room.viewOnly); keyboard(); } },
      { label: 'Copy here, paste there', checked: k.clipboard, disabled: room.looking,
        title: 'Copied text goes both ways while you use the other Mac. Passwords marked as such stay where they are.',
        action: () => { room.set({ clipboard: !k.clipboard }); keyboard(); } },
      { separator: true },
      { label: 'Full screen', icon: 'maximize', hint: '⌃⌥F', disabled: !room.view, action: () => void fullscreen() },
      { label: 'Details', icon: 'gauge', checked: details, action: () => { details = !details; keyboard(); } },
      { separator: true },
      { label: 'Disconnect', icon: 'logout', action: disconnect },
    ];
  }

  function disconnect(): void {
    room.leave();
    if (isPopout) void closePopoutWindow();
    else router.go('rooms');
  }

  /** Another window shows it from now on. A window that was only for it goes. */
  async function giveUp(): Promise<void> {
    if (isPopout) {
      room.leave();
      if (await closePopoutWindow()) return;
    }
    await room.replaced();
  }

  const WAY_ON = { network: 'Allow…', here: 'Show it here', open: 'Connect again', again: 'Connect again', take_over: 'Take over…', add: 'Add it again…' } as const;
  async function goOn(): Promise<void> {
    const p = room.problem;
    if (p?.action === 'add') { adding = true; return; }
    if (p?.action === 'network') { void allowNetwork(); void room.connect(); return; }
    if (p?.action === 'here') { void room.bringHere(); return; }
    if (p?.action !== 'take_over') { void room.connect(); return; }
    const ok = await confirmer.ask(
      `${p.label}. Their connection to ${name} ends, and yours opens.`,
      { title: `Take over ${name}?`, confirmLabel: 'Take over' });
    if (ok) void room.connect(true);
  }
  async function added(id: string | null): Promise<void> {
    adding = false;
    if (!id || id === room.id) { void room.connect(); return; }
    await tick();
    router.go(computerRoute(id));
  }
  async function ownWindow(): Promise<void> {
    openError = '';
    try {
      await openComputer(computerId, room.name || 'Rooms');
    } catch (e) {
      openError = loadErrorText(e);
    }
  }

  const PROBLEM_ICON: Record<string, IconName> = {
    offline: 'cloud', no_network: 'cloud', replaced: 'external', in_use: 'people', stopped: 'hand', off: 'lock', not_allowed: 'lock', update: 'download', no_capture: 'eyeOff', failed: 'warning',
  };
</script>

<div class="computer" bind:this={rootEl}>
  <PageHeader title={room.name || 'Your other Mac'} more={nativeScreenAvailable ? menu : undefined} tabsMin={0.6}>
    {#snippet leading()}
      {#if !isPopout}
        <button type="button" class="icon-btn" aria-label="Back to Rooms" title="Back to Rooms" onclick={disconnect}><Icon name="chevronLeft" size={14} /></button>
      {/if}
    {/snippet}
    {#snippet badge()}{#if live && room.looking}<Badge tone="neutral" label="View only" />{/if}{/snippet}
    {#snippet tabs()}<ComputerTabs {room} onpick={picked} />{/snippet}
    {#snippet actions()}
      <span class="status" data-testid="computer-status">{status}</span>
      {#if nativeScreenAvailable && !room.limited}
        <button type="button" class="btn small" data-keep disabled={!live || blank || room.looking} aria-haspopup="menu"
          title={room.looking ? 'You can only look' : 'Shortcuts macOS keeps for the Mac you sit at'} onclick={sendMenu}>Send…</button>
      {/if}
    {/snippet}
  </PageHeader>

  {#if failure}
    <Notice tone="danger" title={failure} ondismiss={() => (failure = '')} testid="computer-failure" />
  {/if}
  {#if toast && behind}
    <!-- The toast itself was read out already. -->
    <Notice tone={toast.level === 'error' ? 'danger' : toast.level === 'warn' ? 'warn' : 'info'} title={toast.title} announce="" testid="computer-toast"
      action={toast.action ? { label: toast.action.label, onclick: () => void toasts.runAction(toast.id) } : undefined}
      ondismiss={() => toasts.dismiss(toast.id)}>{toast.body ?? ''}</Notice>
  {/if}
  {#if live && room.noGrab}
    <Notice tone="warn" title="⌘Tab and ⌘Space stay on this Mac" testid="computer-no-grab"
      action={{ label: 'Allow…', onclick: () => void allowGrab() }} ondismiss={() => (room.noGrab = false)}>
      macOS here does not let Otto send them yet. Allow it, then turn on “Send all shortcuts” again.
    </Notice>
  {/if}
  {#if live && !blank && room.state}
    {#if room.note && !room.state.locked}
      <Notice tone="info" title={room.note} ondismiss={() => (room.note = '')} testid="computer-note" />
    {/if}
    {#if !room.state.can_capture}
      <Notice tone="warn" title="{name} can’t show its screen" testid="computer-no-capture">On {name}, open Rooms and allow Screen Recording.</Notice>
    {:else if room.state.locked}
      <Notice tone="info" icon="lock" title="{name} is locked" testid="computer-locked"
        action={room.canUnlock ? { label: 'Type the password', onclick: keyboard } : undefined}>
        {room.canUnlock ? 'Type its password in the picture to unlock it.' : 'Unlock it there.'}
      </Notice>
    {/if}
    {#if room.barred && !lookNoticed}
      <Notice tone="warn" title="View only" ondismiss={() => (lookNoticed = true)} testid="computer-view-only">{viewOnlyHint(name)}</Notice>
    {/if}
  {/if}

  <div class="body">
    <div class="stage">
      <ScreenPlace bind:this={place} {room} {covered} label="Screen of {name}" />
      {#if !nativeScreenAvailable}
        <div class="over">
          {#if isDesktopApp}
            <EmptyState variant="page" headingLevel={2} icon="external" title="Open it in its own window" body="Another Mac can’t be shown in this pane." actionLabel="Open window" onaction={() => void ownWindow()}>
              {#if openError}<p class="error">{openError}</p>{/if}
            </EmptyState>
          {:else}
            <EmptyState variant="page" headingLevel={2} icon="ide" title="This needs the Otto app" body="Open Otto on your Mac, go to Rooms and choose this computer there." actionLabel="Back to Rooms" onaction={() => router.go('rooms')} />
          {/if}
        </div>
      {:else if room.phase === 'closed' && room.problem}
        {@const p = room.problem}
        <div class="over" class:veil={!!room.picture} data-testid="computer-problem" data-state={p.key}>
          <EmptyState variant="page" headingLevel={2} tone={p.tone === 'bad' ? 'error' : 'neutral'} icon={PROBLEM_ICON[p.key] ?? 'info'}
            title={p.label} body={p.hint || `Only one Mac can control ${name} at a time.`} actionLabel={WAY_ON[p.action]} onaction={() => void goOn()}>
            <button type="button" class="btn ghost" onclick={disconnect}>{isPopout ? 'Close window' : 'Back to Rooms'}</button>
          </EmptyState>
        </div>
      {:else if room.noNetwork}
        <div class="over mid" class:veil={!!room.picture} data-testid="computer-no-network">
          <p class="lead">{NO_NETWORK.label}</p>
          <p class="about">On this Mac, turn on Otto under Local Network. {name} then opens by itself.</p>
          <div class="apps">
            <button type="button" class="btn primary" onclick={() => void allowNetwork()}>Allow…</button>
            <button type="button" class="btn" onclick={disconnect}>{room.phase === 'waiting' ? 'Disconnect' : 'Cancel'}</button>
          </div>
        </div>
      {:else if room.phase === 'opening'}
        <div class="over mid">
          <span class="spinner" aria-hidden="true"></span>
          <p class="lead">Connecting to {name}…</p>
          {#if slow}<p class="about">If Otto isn’t open there, it opens first.</p>{/if}
          <button type="button" class="btn small" onclick={disconnect}>Cancel</button>
        </div>
      {:else if room.phase === 'waiting'}
        <div class="over mid" class:veil={!!room.picture}>
          <span class="spinner" aria-hidden="true"></span>
          <p class="lead">Reconnecting to {name}…</p>
          <p class="about">It comes back by itself. A Mac that sleeps has to be woken first.</p>
          <button type="button" class="btn small" onclick={disconnect}>Disconnect</button>
        </div>
      {:else if blank}
        <div class="over mid" data-testid="computer-blank">
          <p class="lead">{blankTitle}</p>
          <p class="about">{room.blank}</p>
          {#if room.choices.length}
            <div class="apps">
              {#each room.choices as a (a.id)}<button type="button" class="btn" onclick={() => { room.openApp(a.id); keyboard(); }}>{a.name}</button>{/each}
            </div>
          {/if}
        </div>
      {/if}
    </div>
    {#if details}<ComputerDetails {room} onclose={() => { details = false; keyboard(); }} />{/if}
  </div>
</div>
{#if adding}<AddMac onclose={() => (adding = false)} onadded={(id) => void added(id)} />{/if}

<style>
  .computer { display: flex; flex-direction: column; block-size: 100%; min-inline-size: 0; }
  .status { font-size: var(--fs-s); color: var(--text-dim); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .body { flex: 1; display: flex; min-block-size: 0; min-inline-size: 0; }
  .stage { position: relative; flex: 1; min-inline-size: 0; }
  .over { position: absolute; inset: 0; overflow: auto; background: var(--surface); }
  /* The last picture stays visible behind the words. */
  .veil { background: color-mix(in srgb, var(--surface) 82%, transparent); }
  .mid { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--sp-4); padding: var(--sp-8); text-align: center; }
  .lead { margin: 0; font-size: var(--fs-l); font-weight: 500; }
  .about { margin: 0; max-inline-size: 48ch; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .apps { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-4); max-inline-size: 60ch; }
  .error { margin: 0; font-size: var(--fs-s); color: var(--danger); overflow-wrap: anywhere; }
</style>
