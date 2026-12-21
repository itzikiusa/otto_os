import { api, ApiError } from '../../lib/api/client';
import type { IdeFileReadResp, IdeFileWriteResp, IdeHistorySnapshotResp } from '../../lib/api/types';
import { readIdeUndoDraft, isSecretIdePath } from '../../lib/components/cm-ide-drafts';
import { readIdePreferences } from '../../lib/components/cm-ide-prefs';
import { ideWorkspacePort } from '../../lib/ideWorkspacePort.svelte';
import { HISTORY_LIMIT, restoreText, type Checkpoint } from './agentCheckpoint';

type Selection = {
  workspace: string;
  root: string;
  path: string;
  chunk: Checkpoint;
};

function preferences(path: string) {
  if (path.trim() !== path || isSecretIdePath(path) || path.split('/').includes('.git')) {
    throw new Error('This path is excluded from checkpoint recovery.');
  }
  const prefs = readIdePreferences();
  if (!prefs.localHistoryEnabled) throw new Error('Enable Local History in IDE settings to keep recovery copies.');
  const draft = readIdeUndoDraft(path);
  if (ideWorkspacePort.current.tabs.some(t => t.path === path && t.dirty) || (draft && draft.savedContent !== draft.draftContent)) {
    throw new Error('This file has unsaved IDE changes. Review and save them before trying again.');
  }
  return { local_history_enabled: true, local_history_retention_days: prefs.localHistoryRetentionDays };
}

export async function previewFile({ root, workspace, path, chunk }: Selection, signal?: AbortSignal) {
  preferences(path);
  const query = new URLSearchParams({ kind: 'local', workspace_id: workspace, root, path });
  const file = await api.get<IdeFileReadResp>('/ide/fs/file?' + query, signal);
  if (file.path !== path || file.binary || file.read_only || file.truncated || file.size > HISTORY_LIMIT ||
      !/^[a-f0-9]{64}$/.test(file.sha256) || new TextEncoder().encode(file.content).length !== file.size) {
    throw new Error('Choose a complete, writable local text file of up to 2 MiB at its original path.');
  }
  return { file, next: restoreText(file.content, chunk) };
}

export type Preview = Awaited<ReturnType<typeof previewFile>>;
export type Receipt = { before: string; after: string; sha: string };

export async function saveCheckpoint(
  selected: Selection, preview: Preview, label: string, check: () => void,
): Promise<Receipt> {
  const { path, root, workspace } = selected;
  const target = { kind: 'local', root, workspace_id: workspace };
  const snapshot = async (stage: string, content: string, sha: string) => {
    const { entry } = await api.post<IdeHistorySnapshotResp>('/ide/history/snapshot', {
      target, path, content, label: stage + ' · ' + label, ...preferences(path),
    });
    if (!entry.id || entry.sha256 !== sha || entry.path !== path) throw new Error('Couldn’t verify the Local History copy.');
    return entry.id;
  };
  const changed = 'The file changed after preview. Review a new preview before restoring.';
  check();
  const { file, next } = await previewFile(selected);
  if (file.sha256 !== preview.file.sha256 || next !== preview.next) throw new Error(changed);
  check();
  const before = await snapshot('Before restore', file.content, file.sha256);
  check();
  // Never call the whole-file History restore route. The normal save path
  // compares our preview hash immediately before replacing the file.
  let written: IdeFileWriteResp;
  try {
    written = await api.put<IdeFileWriteResp>('/ide/fs/file', {
      target, path, content: next, expected_sha256: file.sha256, create_dirs: false, ...preferences(path),
    });
  } catch (e) {
    if (e instanceof ApiError && e.status === 409) throw new Error(changed);
    throw new Error('Couldn’t confirm the save. Inspect the file and Local History before trying again.');
  }
  // A failed label must never offer to replay a successful write.
  const after = await snapshot('After restore', next, written.sha256).catch(() => '');
  return { before, after, sha: written.sha256 };
}
