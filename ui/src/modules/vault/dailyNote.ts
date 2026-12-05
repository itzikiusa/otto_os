import { ApiError } from '../../lib/api/client';
import { vaultDir, vaultNote, writeVaultNote } from '../../lib/api/vault';
import { loadErrorText } from '../../lib/loadError';
import { toasts } from '../../lib/toast.svelte';
import { vault } from './vault.svelte';

export async function openDailyNote(): Promise<void> {
  const id = vault.current?.id;
  if (id === undefined) return;

  const workspace = vault.wsId;
  const version = vault.noteNavigationVersion;
  const isCurrent = () => vault.current?.id === id && vault.wsId === workspace && vault.noteNavigationVersion === version;
  const now = new Date();
  const month = String(now.getMonth() + 1).padStart(2, '0');
  const day = String(now.getDate()).padStart(2, '0');
  const date = `${now.getFullYear()}-${month}-${day}`;
  const path = `${date}.md`;

  try {
    const { entries } = await vaultDir(workspace, id, '');
    if (!isCurrent()) return;
    if (!entries.some((entry) => entry.path === path)) {
      try {
        await writeVaultNote(workspace, id, { path, content: `# ${date}\n\n`, if_hash: '' });
        if (isCurrent()) void vault.refreshTree();
      } catch (writeError) {
        if (!(writeError instanceof ApiError) || writeError.status !== 409) throw writeError;
        // Another click or device may have created the note since the read.
        await vaultNote(workspace, id, path);
      }
    }
    if (isCurrent()) await vault.open(path);
  } catch (error) {
    if (isCurrent()) toasts.error('Couldn’t open the daily note', loadErrorText(error));
  }
}
