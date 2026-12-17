<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import Icon from './Icon.svelte';
  import { computerPane, type ComputerMode } from '../stores/computerPane.svelte';
  import { ctxMenu, type MenuItem } from '../contextmenu.svelte';
  import { router } from '../router.svelte';
  import { auth } from '../stores/auth.svelte';
  import { toasts } from '../toast.svelte';
  let { mode }: { mode: ComputerMode } = $props();
  function currentButton() {
    return document.querySelector<HTMLButtonElement>(`[data-testid="${mode}-computer"]`);
  }
  // A focused inbox control can be replaced by the toolbar in one render.
  // Hand focus to its replacement only if nothing else has taken it.
  let focused = false;
  function blurred(event: FocusEvent) {
    if (event.relatedTarget) focused = false;
    else queueMicrotask(() => { focused = false; });
  }
  onDestroy(() => {
    if (!focused) return;
    const route = router.parts.join('/');
    void tick().then(() => {
      if (document.activeElement === document.body && !computerPane.active && route === router.parts.join('/')) {
        currentButton()?.focus({ preventScroll: true });
      }
    });
  });

  async function choose(e: MouseEvent) {
    const el = e.currentTarget as HTMLButtonElement;
    const owner = auth.me?.id;
    if (!computerPane.available || !owner) return;
    // An empty Sessions list moves this control from the inbox to the toolbar
    // as initial data settles. Follow that move only on the same local page.
    const route = router.parts.join('/');
    const trigger = () => computerPane.available && !computerPane.active && owner === auth.me?.id &&
      route === router.parts.join('/') && (el.isConnected ? el : currentButton());
    try {
      const { computers, currentPairing } = await import('../pairedComputers');
      const anchor = trigger();
      if (!anchor) return;
      const items: MenuItem[] = [{ label: 'This Mac', checked: true, pinned: true }];
      const saved = computers(owner);
      const seen = new Set<string>(), repeated = new Set<string>();
      for (const { name } of saved) {
        const key = name.toLowerCase();
        if (seen.has(key)) repeated.add(key);
        seen.add(key);
      }
      for (const target of saved) {
        let host: string | undefined;
        if (target.name !== target.origin) {
          try { host = new URL(target.origin).host; } catch { host = target.origin; }
        }
        const qualify = host && repeated.has(target.name.toLowerCase());
        items.push({
          label: qualify ? `${target.name} · ${host}` : target.name, hint: qualify ? undefined : host,
          title: target.origin, searchText: target.origin, checked: false, action() {
            const current = trigger() && currentPairing(owner, target);
            if (!current) {
              toasts.warn('Pairing changed', 'Choose this computer again.');
              return;
            }
            computerPane.open(mode, current, current.name);
          },
        });
      }
      items.push({ separator: true }, { label: 'Manage computers…', icon: 'gear', pinned: true,
        action: () => router.go('settings/remote-computers') });
      ctxMenu.showAt(anchor, items, { wide: true, filter: items.length > 10, filterPlaceholder: 'Find a computer' });
    } catch { toasts.error('Couldn’t load computers', 'Open Remote computers in Settings to review your pairings.'); }
  }
</script>

{#if computerPane.available}
  <button class="icon-btn computer" type="button" data-testid={mode + '-computer'} aria-label="Choose computer · This Mac"
    aria-haspopup="menu" title="This Mac · Choose computer" onclick={choose}
    onfocus={() => { focused = true; }} onblur={blurred}>
    <Icon name="server" size={14} />
  </button>
{/if}

<style>
  .computer { flex-shrink: 0; }
</style>
