import { api } from '../../lib/api/client';
import type { FileChange } from '../../lib/api/types';
import { copyTextOrThrow } from '../../lib/clipboard';
import { toastError } from '../../lib/toastError';
import { toasts } from '../../lib/toast.svelte';
import { buildStagedOnlyPatchResult } from './gitWorktreeGraphWipInsights';

// OT-13.16: Export and copy ONLY staged changes as a reviewable patch.
export async function copyStagedPatch(id: string, readChanges: () => readonly FileChange[]): Promise<void> {
  try {
    const exported = await api.get<{ patch: string; staged_paths: string[] }>(
      `/repos/${encodeURIComponent(id)}/staged-patch`,
    );
    const res = buildStagedOnlyPatchResult(exported.patch, readChanges());
    if (!res.patch) {
      toasts.info('Nothing staged to copy', 'Stage at least one file with textual changes first.');
      return;
    }
    await copyTextOrThrow(res.patch);
    toasts.success(res.toastSummary);
  } catch (e) {
    toastError('Couldn’t copy staged patch', e);
  }
}
