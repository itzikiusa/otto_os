import type { DiffResp, FileDiff, Session } from './api/types';
import { hiddenFromAgents, isForeground, isThreadSurfaceSession } from './stores/sessionBuckets.ts';
import { filePatch } from './diff/diff-model.ts';

export interface HandoffSource {
  title: string;
  scope: string;
  text: string;
  current: () => boolean;
  verify?: (signal: AbortSignal) => Promise<boolean>;
}

export function availableTarget(s: Session, workspaceId: string): boolean {
  return s.workspace_id === workspaceId && s.kind === 'agent' && !s.archived &&
    isForeground(s) && !hiddenFromAgents(s) && !isThreadSurfaceSession(s) &&
    s.live !== false && !s.prompt_waiting && ['running', 'working', 'idle'].includes(s.status);
}

// A session row can survive a restart or a change of provider. Never redirect
// a pending draft to another conversation just because the row id matches.
export function sameTarget(snapshot: Session, actual: Session | null): boolean {
  return !!actual && actual.live === true && availableTarget(actual, snapshot.workspace_id) &&
    actual.id === snapshot.id && actual.provider === snapshot.provider &&
    actual.provider_session_id === snapshot.provider_session_id && actual.cwd === snapshot.cwd &&
    actual.title === snapshot.title && actual.created_at === snapshot.created_at &&
    actual.created_by === snapshot.created_by && actual.connection_id === snapshot.connection_id;
}

export function diffFile(diff: DiffResp | null, path: string): FileDiff | null {
  if (!diff || diff.truncated || diff.files.length !== 1) return null;
  const f = diff.files[0];
  return f.path === path && !f.is_binary && f.fingerprint && !f.hunks_omitted &&
    !f.too_large && f.hunks.length ? f : null;
}

export function diffSource(file: FileDiff, url: string, current: HandoffSource['current'],
  reload: (signal: AbortSignal) => Promise<DiffResp>): HandoffSource {
  const params = new URLSearchParams(url.split('?')[1]);
  const side = params.get('target') === 'staged' ? 'Staged' : params.get('target') === 'worktree' ? 'Unstaged' : 'Combined';
  const title = `${side} diff · ${file.path}`;
  const { path, fingerprint } = file;
  const patch = filePatch(file);
  return {
    title, text: `${title}\n\n\x60\x60\x60diff\n${patch}\x60\x60\x60`, current,
    scope: 'Includes this file’s changes and surrounding lines. Excludes other files and history.' +
      (params.has('ignore_whitespace') ? ' Whitespace changes are hidden.' : ''),
    async verify(signal) {
      const latest = diffFile(await reload(signal), path);
      return !!latest && latest.fingerprint === fingerprint && filePatch(latest) === patch;
    },
  };
}
