import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { browser } from '../../lib/stores/browser.svelte';
import { toastError } from '../../lib/toastError';
import { toasts } from '../../lib/toast.svelte';

export function pageSaver(loadVaults: () => Promise<{ id: number; name: string }[]>) {
  let vaultSaving = $state(false);
  async function saveToVault(vaultId: number, url: string, derived: string): Promise<void> {
    if (vaultSaving) return;
    vaultSaving = true;
    try {
      // Always pass a summary — the prior /summarize output when present,
      // else a slice of the already-fetched page markdown. Either way this
      // keeps the daemon on the caller-supplied-summary path (no second page
      // fetch); omitting it would make vault-save re-fetch the URL server-side.
      const resp = await browser.vaultSave(url, vaultId, derived);
      toasts.success('Saved to vault', resp.note_path);
    } catch (e) {
      toastError('Couldn’t save to the vault', e);
    } finally {
      vaultSaving = false;
    }
  }

  async function doVaultSave(anchor: HTMLElement): Promise<void> {
    // Snapshot the page now: picking a vault must not save a tab switched to meanwhile.
    const url = browser.activeTab?.url;
    if (!url) return;
    const derived = browser.summary || browser.page?.markdown?.slice(0, 4000) || '';
    const vaults = await loadVaults();
    if (vaults.length === 0) {
      toasts.warn('No vault registered', 'Open the Vault module and register one first.');
      return;
    }
    if (vaults.length === 1) {
      await saveToVault(vaults[0].id, url, derived);
      return;
    }
    const items: MenuItem[] = vaults.map((v) => ({
      label: v.name,
      icon: 'note',
      action: () => void saveToVault(v.id, url, derived),
    }));
    ctxMenu.showAt(anchor, items);
  }

  return { get busy() { return vaultSaving; }, save: doVaultSave };
}
