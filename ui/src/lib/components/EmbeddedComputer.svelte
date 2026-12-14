<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { ctxMenu } from '../contextmenu.svelte';
  import { paneBounds, LatestPaneLayout, type PaneBounds } from '../nativePanePolicy';
  import { currentPairing } from '../pairedComputers';
  import { router } from '../router.svelte';
  import { auth } from '../stores/auth.svelte';
  import { computerPane, type ComputerSelection } from '../stores/computerPane.svelte';
  import { sidePane } from '../stores/sidePane.svelte';
  import { ui } from '../stores/ui.svelte';
  import { toasts } from '../toast.svelte';
  import Icon from './Icon.svelte';
  import LoadState from './LoadState.svelte';

  let props: { selection: ComputerSelection } = $props();
  // The parent keys this component by instance. Cleanup and late native
  // responses must keep the old identity even when Retry changes the prop.
  const selection = untrack(() => props.selection);
  let name = $state(selection.name);
  let surface: HTMLElement;
  let back: HTMLButtonElement;
  let ready = $state(false);
  let error = $state('');
  let schedule: (() => void) | undefined;
  const blocked = $derived(ui.overlayOpen || ctxMenu.open || ui.navDrawerOpen ||
    ui.rightOverlayOpen || sidePane.dragging);
  function valid() {
    return computerPane.available && auth.me?.id === selection.owner &&
      computerPane.active?.instance === selection.instance && router.parts.join('/') === selection.route;
  }
  function local() {
    if (computerPane.active?.instance === selection.instance) computerPane.local();
  }
  function check() {
    const current = valid() && currentPairing(selection.owner, selection);
    if (!current) { local(); return false; }
    name = current.name;
    return true;
  }
  function retry() {
    if (check()) computerPane.open(selection.mode, selection, name);
  }
  function returnToLocal() {
    const mode = selection.mode;
    local();
    void tick().then(() => document.querySelector<HTMLButtonElement>(`[data-testid="${mode}-computer"]`)?.focus());
  }

  $effect(() => { if (!valid()) local(); });
  $effect(() => {
    void blocked; void ui.zoom; void ui.railExpanded; void sidePane.placement;
    schedule?.();
  });

  onMount(() => {
    if (!check()) return;
    back.focus({ preventScroll: true });
    const { origin, fingerprint, profile, mode, instance } = selection;
    let frame = 0, stopped = false, sent = false;
    let previous: PaneBounds | null = null;
    const close = () => invoke('close_remote_pane', { instance }).catch(() => {
      toasts.warn('Couldn’t close the remote view', 'Close this window if the remote view is still visible.');
    });
    // The child runs its own Otto client and transport. The host sends only
    // geometry and the selected pairing. A slow resize cannot undo a hide.
    const queue = new LatestPaneLayout<{ bounds: PaneBounds; visible: boolean }>(async ({ bounds, visible }) => {
      if (!valid()) return;
      if (!sent) {
        if (!visible || !check()) return;
        sent = true;
        await invoke('open_remote_pane', { origin, fingerprint, profile: profile ?? null, mode, bounds, instance });
        if (stopped || !valid()) { await close(); return; }
        ready = true;
      } else {
        await invoke('update_remote_pane', { instance, bounds, visible });
      }
    }, () => {
      if (stopped) return;
      queue.stop();
      if (sent) { void close(); sent = false; }
      error = 'Check the connection and pairing in Remote computers, then try again.';
    });
    const layout = () => {
      if (frame || stopped || error) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        const bounds = paneBounds(surface.getBoundingClientRect(), window.innerWidth, window.innerHeight, ui.zoom);
        if (bounds) previous = bounds;
        if (previous) queue.push({ bounds: previous, visible: !!bounds && !blocked && !document.hidden });
      });
    };
    const refresh = () => { if (check()) layout(); };
    schedule = layout;
    const observer = new ResizeObserver(layout);
    observer.observe(surface);
    window.addEventListener('resize', layout);
    window.addEventListener('storage', refresh);
    window.addEventListener('otto:computers-changed', refresh);
    document.addEventListener('visibilitychange', layout);
    layout();
    return () => {
      stopped = true;
      schedule = undefined;
      queue.stop();
      cancelAnimationFrame(frame);
      observer.disconnect();
      window.removeEventListener('resize', layout);
      window.removeEventListener('storage', refresh);
      window.removeEventListener('otto:computers-changed', refresh);
      document.removeEventListener('visibilitychange', layout);
      if (sent) void close();
    };
  });
</script>

<section aria-label="Remote {selection.mode}" class="remote-computer">
  <header>
    <button type="button" class="btn small" bind:this={back} onclick={returnToLocal} title="Return to this Mac">
      <Icon name="chevronLeft" size={13} /> Local
    </button>
    <Icon name="server" size={14} />
    <div class="identity" title={selection.origin}>
      <strong class="ellipsis" dir="auto" title={name}>{name}</strong>
      {#if name !== selection.origin}<bdi dir="ltr" class="ellipsis" title={selection.origin}>{selection.origin}</bdi>{/if}
    </div>
    <span>Remote {selection.mode}</span>
  </header>
  <div class="surface" bind:this={surface} data-testid="remote-surface">
    {#if !ready || error}
      <LoadState what="remote {selection.mode}" loading={!error} {error} empty onretry={retry} />
    {/if}
  </div>
</section>

<style>
  .remote-computer { flex: 1; display: flex; flex-direction: column; inline-size: 100%; block-size: 100%; min-inline-size: 0; min-block-size: 0; }
  header { display: flex; align-items: center; gap: var(--sp-3); padding: var(--sp-2) var(--sp-3); border-block-end: 1px solid var(--separator); color: var(--text-dim); font-size: var(--fs-s); }
  header > span, button { flex-shrink: 0; }
  .identity { display: flex; flex-wrap: wrap; align-items: baseline; column-gap: var(--sp-2); flex: 1; min-inline-size: 0; }
  strong { color: var(--text); }
  @media (max-width: 640px) {
    header { display: grid; grid-template-columns: auto auto minmax(0, 1fr) auto; row-gap: 2px; }
    .identity { display: contents; }
    .identity bdi { grid-column: 3 / -1; grid-row: 2; }
    header > span { grid-column: 4; grid-row: 1; }
  }
  .surface { flex: 1; min-block-size: 0; overflow: auto; }
</style>
