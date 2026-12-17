// The toolbar and the Changes pane show the same destination. Share one
// preview while either is visible. A push itself always resolves a fresh
// target (including the source SHA and lease) immediately before preflight.
import { pushPreviewState, type Scope } from './pushPreviewState.svelte';
import { gitApi } from '../../lib/api/git';
import { api } from '../../lib/api/client';
import type { PushTarget, RemoteInfo } from '../../lib/api/types';

// The saved repository URL can outlive the actual remote. With no
// upstream, check the current configuration before resolving a target.
// The toolbar and composer share this read even for a local-only repo.
async function resolvePreview({ repoId, upstream }: Scope): Promise<PushTarget | null> {
  if (!upstream && !(await api.get<RemoteInfo[]>(`/repos/${encodeURIComponent(repoId)}/remotes`)).length) return null;
  return gitApi.pushTarget(repoId);
}

export function createPushPreview(read: () => Scope) {
  return pushPreviewState(read, resolvePreview);
}
