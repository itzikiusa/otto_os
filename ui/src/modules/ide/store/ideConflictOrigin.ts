// The live event listener records revisions before the editor opens.
// Keep this registry independent of the three-way merge and diff code.
export interface ExternalChangeOrigin {
  kind: 'agent' | 'external';
  label: string;
  sessionId?: string | null;
  sessionTitle?: string | null;
}

export interface AgentSessionHint {
  id?: string;
  kind?: string;
  status?: string;
  title?: string | null;
  provider?: string | null;
  workspace_id?: string | null;
}

export interface AgentWriteProvenanceRecord {
  targetKey: string;
  path: string;
  revisionSha256: string;
  sessionId: string;
  sessionTitle?: string | null;
  provider?: string | null;
  recordedAt: number;
}

export interface ConflictTargetHint {
  kind: string;
  root: string;
  connection_id?: string | null;
  workspace_id?: string | null;
}

const MAX_REVISIONS_PER_FILE = 16;
const MAX_TRACKED_PROVENANCE_FILES = 500;
const agentWriteProvenance = new Map<string, AgentWriteProvenanceRecord[]>();

function targetKeyForConflict(target: string | ConflictTargetHint): string {
  if (typeof target === 'string') return target;
  return `${target.kind}:${target.connection_id ?? ''}:${target.root}`;
}

function normalizeProvenancePath(path: string): string {
  return path.replace(/\\/g, '/').replace(/\/+/g, '/');
}

function provenanceKey(targetKey: string, path: string): string {
  return `${targetKey}\0${normalizeProvenancePath(path)}`;
}

/**
 * Record verified write provenance for an agent file write tied strictly to
 * `(target, path, revisionSha256)`. Only revisions matching a recorded write
 * are attributed to an agent session.
 */
export function recordAgentFileWrite(record: {
  target: string | ConflictTargetHint;
  path: string;
  revisionSha256: string;
  sessionId: string;
  sessionTitle?: string | null;
  provider?: string | null;
  recordedAt?: number;
}): void {
  const rev = record.revisionSha256.trim();
  const sid = record.sessionId.trim();
  if (!rev || !sid || !record.path) return;
  const targetKey = targetKeyForConflict(record.target);
  const path = normalizeProvenancePath(record.path);
  const key = provenanceKey(targetKey, path);
  const entry: AgentWriteProvenanceRecord = {
    targetKey,
    path,
    revisionSha256: rev,
    sessionId: sid,
    sessionTitle: record.sessionTitle ?? null,
    provider: record.provider ?? null,
    recordedAt: record.recordedAt ?? Date.now(),
  };
  const existing = agentWriteProvenance.get(key) ?? [];
  const next = [entry, ...existing.filter((r) => r.revisionSha256 !== rev)].slice(0, MAX_REVISIONS_PER_FILE);
  agentWriteProvenance.delete(key);
  agentWriteProvenance.set(key, next);
  while (agentWriteProvenance.size > MAX_TRACKED_PROVENANCE_FILES) {
    const oldest = agentWriteProvenance.keys().next().value;
    if (oldest === undefined) break;
    agentWriteProvenance.delete(oldest);
  }
}

export function clearAgentFileWrites(target?: string | ConflictTargetHint): void {
  if (target === undefined) {
    agentWriteProvenance.clear();
    return;
  }
  const prefix = `${targetKeyForConflict(target)}\0`;
  for (const key of agentWriteProvenance.keys()) {
    if (key.startsWith(prefix)) agentWriteProvenance.delete(key);
  }
}

export function lookupAgentFileWrite(
  target: string | ConflictTargetHint,
  path: string,
  revisionSha256: string | null | undefined,
  explicitRecords?: readonly AgentWriteProvenanceRecord[] | null,
): AgentWriteProvenanceRecord | null {
  const rev = typeof revisionSha256 === 'string' ? revisionSha256.trim() : '';
  if (!rev || !path) return null;
  const targetKey = targetKeyForConflict(target);
  const normPath = normalizeProvenancePath(path);
  if (explicitRecords) {
    for (let i = explicitRecords.length - 1; i >= 0; i--) {
      const r = explicitRecords[i];
      if (r.targetKey === targetKey && normalizeProvenancePath(r.path) === normPath && r.revisionSha256 === rev) {
        return r;
      }
    }
    return null;
  }
  const list = agentWriteProvenance.get(provenanceKey(targetKey, normPath));
  if (!list) return null;
  return list.find((r) => r.revisionSha256 === rev) ?? null;
}

/**
 * Attribute a disk conflict strictly from a verified `(target, path, revisionSha256)`
 * write record. Never guesses from active workspace sessions — when provenance is
 * unavailable or does not match the revision, labels the change external/unverified.
 */
export function resolveConflictOriginForFile(opts: {
  target: string | ConflictTargetHint;
  path: string;
  revisionSha256?: string | null;
  sessions?: readonly AgentSessionHint[] | null;
  writeRecords?: readonly AgentWriteProvenanceRecord[] | null;
}): ExternalChangeOrigin {
  const rec = lookupAgentFileWrite(opts.target, opts.path, opts.revisionSha256, opts.writeRecords);
  if (rec) {
    const session = Array.isArray(opts.sessions) ? opts.sessions.find((s) => s.id === rec.sessionId) : undefined;
    const name = (rec.sessionTitle || session?.title || rec.provider || session?.provider || '').trim();
    return {
      kind: 'agent',
      label: name ? `Agent edit (${name})` : 'Agent edit',
      sessionId: rec.sessionId,
      sessionTitle: name || null,
    };
  }
  return { kind: 'external', label: 'External edit on disk (unverified origin)' };
}
