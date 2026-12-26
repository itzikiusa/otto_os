<script lang="ts">
  // The Browser page's header actions: the site-credentials key (desktop app,
  // where autofill runs) and a ⋯ menu with a private tab, history, downloads,
  // iOS Simulators & Android Emulators
  // (the only phone icon — the URL bar's device preview is a different
  // thing), Site credentials on the web, and "Clear browsing data" (desktop
  // app only — it clears this Mac's web view; `browser_clear_data` in
  // apps/desktop/src-tauri/src/browser.rs).
  import type { MenuItem } from '../../lib/contextmenu.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { nativeBrowserAvailable } from '../../lib/nativeBrowser';
  import { CLEAR_DATA_TEXT, clearBrowsingData } from './clearBrowsingData';

  let {
    oncredentials,
    onsimulators,
    onhistory,
    ondownloads,
    onprivate,
    simActive = false,
  }: {
    oncredentials: () => void;
    onsimulators?: () => void;
    onhistory: () => void;
    ondownloads: () => void;
    onprivate: () => void;
    simActive?: boolean;
  } = $props();

  async function clearData(): Promise<void> {
    const ok = await confirmer.ask(CLEAR_DATA_TEXT, {
      title: 'Clear browsing data?',
      confirmLabel: 'Clear browsing data',
      danger: true,
    });
    if (!ok) return;
    try {
      await clearBrowsingData();
      toasts.success('Browsing data cleared', 'Pages already open keep what they loaded until they reload.');
    } catch (e) {
      toastError('Couldn’t clear browsing data', e);
    }
  }

  function more(e: MouseEvent): void {
    const items: MenuItem[] = [];
    if (nativeBrowserAvailable) items.push({ label: 'New private tab', icon: 'eyeOff', action: onprivate });
    items.push({ label: 'History…', icon: 'clock', action: onhistory });
    if (nativeBrowserAvailable) items.push({ label: 'Downloads…', icon: 'download', action: ondownloads });
    items.push({ separator: true });
    if (onsimulators) items.push({ label: 'iOS Simulators & Android Emulators…', icon: 'phone', hint: simActive ? 'Mirroring' : undefined, action: onsimulators });
    if (!nativeBrowserAvailable) items.push({ label: 'Site credentials…', icon: 'key', action: oncredentials });
    else items.push({ label: 'Clear browsing data…', icon: 'trash', action: () => void clearData() });
    ctxMenu.show(e, items);
  }
</script>

{#if nativeBrowserAvailable}
  <button class="icon-btn" aria-label="Site credentials" title="Site credentials" onclick={oncredentials}><Icon name="key" size={14} /></button>
{/if}
<button class="icon-btn" class:sim-on={simActive} aria-label="More browser actions" title="More browser actions" aria-haspopup="menu" onclick={more}><Icon name="more" size={14} /></button>

<style>
  .sim-on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
</style>
