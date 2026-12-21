// Project/connection context shared by IDE file and workspace requests.
import { fileUriToPath } from '../../lib/fileUri';
import type { IdeProjectRoot, IdeTargetSpec } from './store/ideTypes';

export function targetPayload(target: IdeTargetSpec, additionalRoots: string[], projectRoots: IdeProjectRoot[]): IdeTargetSpec {
  return {
    kind: target.kind, workspace_id: target.workspace_id ?? null, root: target.root,
    connection_id: target.kind === 'ssh' ? (target.connection_id ?? null) : null,
    additional_roots: additionalRoots.length > 0 ? additionalRoots : undefined,
    project_folders: projectRoots.map((r) => r.path),
  };
}

export function targetQuery(target: IdeTargetSpec, extra: Record<string, string | boolean | null | undefined>): string {
  const q = new URLSearchParams({ kind: target.kind, root: target.root });
  if (target.kind === 'ssh' && target.connection_id) q.set('connection_id', target.connection_id);
  if (target.workspace_id) q.set('workspace_id', target.workspace_id);
  for (const [k, v] of Object.entries(extra)) if (v !== undefined && v !== null && v !== '') q.set(k, String(v));
  return q.toString();
}

export function resolveTargetPath(root: string, p: string): string {
  let resolved = p;
  if (/^file:/i.test(p)) {
    resolved = fileUriToPath(p);
  } else if (!p.startsWith('/') && !/^[A-Za-z]:[\\/]/.test(p)) {
    const base = root.replace(/\/+$/, '');
    resolved = base ? `${base}/${p.replace(/^\/+/, '')}` : p;
  }
  return resolved;
}
