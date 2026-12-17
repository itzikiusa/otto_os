// Take one side of a conflicted file (moved out of WipPanel.svelte).
import { api } from '../../../lib/api/client';
import type { RepoStatusResp } from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';

/** Resolve one conflicted file by taking a whole side (`git checkout
 *  --ours/--theirs` + stage). Confirmed — it discards the other side. */
export async function takeSide(repoId: string, path: string, side: 'ours' | 'theirs', onstatus: (s: RepoStatusResp) => void): Promise<void> {
  const ok = await confirmer.ask(
    `Resolve ${path} by keeping ${side === 'ours' ? 'YOUR version (ours)' : 'THEIR version (theirs)'}? If that side deleted the file, it will be deleted. The other side's changes are discarded.`,
    { title: `Take ${side}`, confirmLabel: `Take ${side}`, danger: true },
  );
  if (!ok) return;
  try {
    onstatus(await api.post<RepoStatusResp>(`/repos/${encodeURIComponent(repoId)}/conflict/resolve`, { path, content: '', side }));
    toasts.success('Resolved', `${path} — kept ${side}`);
  } catch (e) {
    toastError('Couldn’t resolve the conflict', e);
  }
}
