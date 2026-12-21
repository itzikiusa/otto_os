import { api } from '../../lib/api/client';
import type { BrowserVaultSaveResp } from '../../lib/api/types';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { browser } from '../../lib/stores/browser.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { toastError } from '../../lib/toastError';
import { toasts } from '../../lib/toast.svelte';

export function pageSaver(loadVaults: () => Promise<{ id: number; name: string }[]>) {
  let vaultSaving = $state(false);

  async function saveToVault(
    vaultId: number,
    url: string,
    derived: string,
    opts?: { annotationIds?: readonly string[]; marksInSummary?: boolean },
  ): Promise<void> {
    if (vaultSaving) return;
    vaultSaving = true;
    try {
      let resp: BrowserVaultSaveResp;
      if (opts?.annotationIds && ws.currentId) {
        // Explicit selected-marks path (OT-23.09): passes selected annotation IDs
        // to the server so ONLY those marks are written once and omitted marks
        // are excluded from the persisted Vault note.
        resp = await api.post<BrowserVaultSaveResp>(
          `/workspaces/${encodeURIComponent(ws.currentId)}/browser/vault-save`,
          {
            url,
            vault_id: vaultId,
            summary: derived,
            annotation_ids: [...opts.annotationIds],
            marks_in_summary: opts.marksInSummary ?? false,
          },
        );
      } else {
        resp = await browser.vaultSave(url, vaultId, derived);
      }
      toasts.success('Saved to vault', resp.note_path);
    } catch (e) {
      toastError('Couldn’t save to the vault', e);
    } finally {
      vaultSaving = false;
    }
  }

  async function pickVaultAndSave(
    anchor: HTMLElement,
    url: string,
    content: string,
    opts?: { annotationIds?: readonly string[]; marksInSummary?: boolean },
  ): Promise<void> {
    if (!url) return;
    const vaults = await loadVaults();
    if (vaults.length === 0) {
      toasts.warn('No vault registered', 'Open the Vault module and register one first.');
      return;
    }
    if (vaults.length === 1) {
      await saveToVault(vaults[0].id, url, content, opts);
      return;
    }
    const items: MenuItem[] = vaults.map((v) => ({
      label: v.name,
      icon: 'note',
      action: () => void saveToVault(v.id, url, content, opts),
    }));
    ctxMenu.showAt(anchor, items);
  }

  async function saveWithContent(anchor: HTMLElement, url: string, content: string): Promise<void> {
    await pickVaultAndSave(anchor, url, content);
  }

  async function saveSelectedMarks(
    anchor: HTMLElement,
    url: string,
    selectedIds: readonly string[],
    summary: string,
  ): Promise<void> {
    await pickVaultAndSave(anchor, url, summary, {
      annotationIds: selectedIds,
      marksInSummary: false,
    });
  }

  async function doVaultSave(anchor: HTMLElement): Promise<void> {
    // Snapshot the page now: picking a vault must not save a tab switched to meanwhile.
    const url = browser.page?.url || browser.activeTab?.url;
    if (!url) return;
    const derived = browser.summary || browser.page?.markdown?.slice(0, 4000) || '';
    await saveWithContent(anchor, url, derived);
  }

  return {
    get busy() { return vaultSaving; },
    save: doVaultSave,
    saveCustom: saveWithContent,
    saveSelectedMarks,
  };
}
