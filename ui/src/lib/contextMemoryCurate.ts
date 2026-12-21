// Workspace memory curation: canonical decisions, task provenance, private
// scratch notes, language/repository example filtering, and temporary
// release-bound decisions (OT-07.07, 08, 11, 12, 14).
import {
  loadProjectScopedRecord,
  saveProjectScopedRecord,
  type KeyValueStorage,
} from './contextMemoryTypes.ts';
import { newId } from './id.ts';

export interface CanonicalNomination {
  status: 'nominated' | 'canonical' | 'revoked';
  nominatedBy: string;
  nominatedAt: string;
  rationale: string;
  endorsedBy: string[];
  requiredEndorsements: number;
  promotedAt?: string;
  revokedBy?: string;
}

export interface SourceTaskProvenance {
  taskId: string;
  taskTitle: string;
  workspaceId: string;
  sessionId?: string;
  url?: string;
  recordedBy: string;
  recordedAt: string;
}

export interface TemporaryDecisionPolicy {
  untilRelease: string;
  markedBy: string;
  markedAt: string;
  reason?: string;
  status: 'active' | 'expired_on_release';
  expiredByRelease?: string;
  expiredAt?: string;
}

export interface DecisionHistoryEntry {
  memoryId: string;
  title: string;
  body: string;
  version: number;
  state: string;
  createdBy: string;
  createdAt: string;
  updatedAt: string;
  sourceRef?: string;
  canonical: boolean;
  temporaryUntilRelease?: string;
}

export interface TranscriptExcerptRef {
  sessionId: string;
  turnIndex: number;
  messageId?: string;
  speaker: string;
  quote: string;
}

export interface TranscriptCorrectionMeta {
  proposalId: string;
  workspaceId: string;
  targetMemoryId?: string;
  reviewerId: string;
  rationale: string;
  transcriptRef: TranscriptExcerptRef;
  status: 'pending' | 'accepted' | 'rejected';
  proposedAt: string;
  reviewedBy?: string;
  reviewedAt?: string;
}

export interface WorkspaceMemoryRecord {
  id: string;
  workspaceId: string;
  recordType: 'item' | 'chunk' | 'scratch';
  kind: string;
  title: string;
  body: string;
  tags: string[];
  entities: string[];
  sourceKind: string;
  sourceRef?: string;
  visibility: 'shared' | 'private';
  state: 'suggested' | 'accepted' | 'stale' | 'contradicted' | 'quarantined';
  active: boolean;
  version: number;
  confidence: number;
  salience: number;
  createdBy: string;
  createdAt: string;
  updatedAt: string;
  accessCount: number;
  language?: string;
  repository?: string;
  excludeFromInjection?: boolean;
  canonical?: CanonicalNomination;
  sourceTask?: SourceTaskProvenance;
  temporaryUntilRelease?: TemporaryDecisionPolicy;
  decisionHistory?: DecisionHistoryEntry[];
  transcriptCorrection?: TranscriptCorrectionMeta;
}

// ── Refresh-safe project-scoped memory store ────────────────────────────────

export function saveProjectMemories(
  storage: KeyValueStorage,
  workspaceId: string,
  memories: readonly WorkspaceMemoryRecord[],
): void {
  const scoped = memories.filter((m) => m.workspaceId === workspaceId);
  saveProjectScopedRecord(storage, 'memories', workspaceId, { items: scoped });
}

export function loadProjectMemories(
  storage: KeyValueStorage,
  workspaceId: string,
): WorkspaceMemoryRecord[] {
  const data = loadProjectScopedRecord<{ items: WorkspaceMemoryRecord[] }>(
    storage,
    'memories',
    workspaceId,
    { items: [] },
  );
  return data.items.filter((m) => m.workspaceId === workspaceId);
}

// ── OT-07.07: Canonical decisions within shared memory ──────────────────────

export function isCanonicalDecision(m: WorkspaceMemoryRecord): boolean {
  if (m.visibility !== 'shared') return false;
  if (m.canonical?.status === 'canonical') return true;
  return m.tags.some((t) => t.toLowerCase() === 'canonical');
}

export function nominateCanonicalDecision(
  memory: WorkspaceMemoryRecord,
  by: string,
  rationale: string,
  requiredEndorsements = 2,
): WorkspaceMemoryRecord {
  if (memory.visibility !== 'shared') {
    throw new Error('Only shared memories can be nominated as canonical team decisions');
  }
  const cleanRationale = rationale.trim();
  if (!cleanRationale) {
    throw new Error('Canonical nomination requires a rationale');
  }
  const required = Math.max(1, requiredEndorsements);
  const now = new Date().toISOString();
  const promoted = required === 1;
  const tags =
    promoted && !memory.tags.includes('canonical') ? [...memory.tags, 'canonical'] : [...memory.tags];
  return {
    ...memory,
    state: promoted ? 'accepted' : memory.state,
    tags,
    updatedAt: now,
    canonical: {
      status: promoted ? 'canonical' : 'nominated',
      nominatedBy: by,
      nominatedAt: now,
      rationale: cleanRationale,
      endorsedBy: [by],
      requiredEndorsements: required,
      promotedAt: promoted ? now : undefined,
    },
  };
}

export function endorseCanonicalDecision(
  memory: WorkspaceMemoryRecord,
  by: string,
): WorkspaceMemoryRecord {
  if (!memory.canonical) {
    throw new Error('Memory has not been nominated as a canonical decision');
  }
  if (memory.canonical.status === 'revoked') {
    throw new Error('Canonical nomination was revoked; re-nominate first');
  }
  const endorsedBy = memory.canonical.endorsedBy.includes(by)
    ? [...memory.canonical.endorsedBy]
    : [...memory.canonical.endorsedBy, by];
  const promoted = endorsedBy.length >= memory.canonical.requiredEndorsements;
  const now = new Date().toISOString();
  const tags =
    promoted && !memory.tags.includes('canonical') ? [...memory.tags, 'canonical'] : [...memory.tags];
  return {
    ...memory,
    state: promoted ? 'accepted' : memory.state,
    tags,
    updatedAt: now,
    canonical: {
      ...memory.canonical,
      endorsedBy,
      status: promoted ? 'canonical' : 'nominated',
      promotedAt: promoted ? (memory.canonical.promotedAt ?? now) : undefined,
    },
  };
}

// ── OT-07.08: Record the source task behind a proposed memory ───────────────

export function createTaskProposedMemory(input: {
  workspaceId: string;
  title: string;
  body: string;
  kind?: string;
  tags?: string[];
  recordedBy: string;
  taskId: string;
  taskTitle: string;
  sessionId?: string;
  url?: string;
}): WorkspaceMemoryRecord {
  const now = new Date().toISOString();
  const taskId = input.taskId.trim();
  if (!taskId) throw new Error('Source task ID is required');
  return {
    id: newId(),
    workspaceId: input.workspaceId,
    recordType: 'item',
    kind: input.kind ?? 'decision',
    title: input.title.trim(),
    body: input.body.trim(),
    tags: [...(input.tags ?? [])],
    entities: [],
    sourceKind: 'task',
    sourceRef: `task:${taskId}`,
    visibility: 'shared',
    state: 'suggested',
    active: true,
    version: 1,
    confidence: 0.9,
    salience: 0.9,
    createdBy: input.recordedBy,
    createdAt: now,
    updatedAt: now,
    accessCount: 0,
    sourceTask: {
      taskId,
      taskTitle: input.taskTitle.trim(),
      workspaceId: input.workspaceId,
      sessionId: input.sessionId,
      url: input.url,
      recordedBy: input.recordedBy,
      recordedAt: now,
    },
  };
}

// ── OT-07.11: Private scratch note excluded from future injection ───────────

export function isExcludedFromInjection(m: WorkspaceMemoryRecord): boolean {
  if (m.excludeFromInjection) return true;
  if (m.recordType === 'scratch' || m.kind === 'scratch') return true;
  return m.tags.some((t) => {
    const low = t.toLowerCase();
    return low === 'no-inject' || low === 'scratch-private';
  });
}

export function createPrivateScratchNote(input: {
  workspaceId: string;
  owner: string;
  title: string;
  body: string;
  tags?: string[];
}): WorkspaceMemoryRecord {
  const now = new Date().toISOString();
  const tags = Array.from(new Set([...(input.tags ?? []), 'no-inject', 'scratch-private']));
  return {
    id: newId(),
    workspaceId: input.workspaceId,
    recordType: 'scratch',
    kind: 'scratch',
    title: input.title.trim(),
    body: input.body.trim(),
    tags,
    entities: [],
    sourceKind: 'manual',
    sourceRef: `scratch:${input.owner}`,
    visibility: 'private',
    state: 'accepted',
    active: true,
    version: 1,
    confidence: 1,
    salience: 0.5,
    createdBy: input.owner,
    createdAt: now,
    updatedAt: now,
    accessCount: 0,
    excludeFromInjection: true,
  };
}

// ── OT-07.12: Filter recalled examples by language and repository ───────────

export function normalizeLang(raw: string): string {
  const low = raw.trim().toLowerCase();
  if (low === 'rs') return 'rust';
  if (low === 'ts' || low === 'tsx') return 'typescript';
  if (low === 'js' || low === 'jsx') return 'javascript';
  if (low === 'py') return 'python';
  if (low === 'golang') return 'go';
  return low;
}

export function extractMemoryLanguage(m: WorkspaceMemoryRecord): string | null {
  if (m.language?.trim()) return normalizeLang(m.language);
  for (const tag of m.tags) {
    const low = tag.trim().toLowerCase();
    if (low.startsWith('lang:')) return normalizeLang(low.slice(5));
    if (low.startsWith('language:')) return normalizeLang(low.slice(9));
  }
  const fence = m.body.match(/```([a-zA-Z0-9_-]+)/);
  return fence ? normalizeLang(fence[1]) : null;
}

export function extractMemoryRepository(m: WorkspaceMemoryRecord): string | null {
  if (m.repository?.trim()) return m.repository.trim().toLowerCase();
  for (const tag of m.tags) {
    const low = tag.trim().toLowerCase();
    if (low.startsWith('repo:')) return low.slice(5).trim();
    if (low.startsWith('repository:')) return low.slice(11).trim();
  }
  return null;
}

export function filterRecalledExamples(
  memories: readonly WorkspaceMemoryRecord[],
  filter: { workspaceId?: string; language?: string; repository?: string },
): WorkspaceMemoryRecord[] {
  const wantLang = filter.language?.trim() ? normalizeLang(filter.language) : null;
  const wantRepo = filter.repository?.trim() ? filter.repository.trim().toLowerCase() : null;
  return memories.filter((m) => {
    if (filter.workspaceId && m.workspaceId !== filter.workspaceId) return false;
    if (isExcludedFromInjection(m)) return false;
    if (wantLang && extractMemoryLanguage(m) !== wantLang) return false;
    if (wantRepo && extractMemoryRepository(m) !== wantRepo) return false;
    return true;
  });
}

// ── OT-07.14: Mark a decision as temporary until a release lands ────────────

function parseSemver(raw: string): [number, number, number] | null {
  const core = raw.trim().replace(/^[vV]/, '').split(/[-+]/)[0];
  const parts = core.split('.');
  if (parts.length === 0 || !/^\d+$/.test(parts[0])) return null;
  const major = Number(parts[0]);
  const minor = parts[1] && /^\d+$/.test(parts[1]) ? Number(parts[1]) : 0;
  const patch = parts[2] && /^\d+$/.test(parts[2]) ? Number(parts[2]) : 0;
  return [major, minor, patch];
}

export function releaseHasLanded(landedRelease: string, targetRelease: string): boolean {
  const l = landedRelease.trim();
  const t = targetRelease.trim();
  if (!l || !t) return false;
  if (l.toLowerCase() === t.toLowerCase()) return true;
  const lv = parseSemver(l);
  const tv = parseSemver(t);
  if (!lv || !tv) return false;
  if (lv[0] !== tv[0]) return lv[0] > tv[0];
  if (lv[1] !== tv[1]) return lv[1] > tv[1];
  return lv[2] >= tv[2];
}

export function markDecisionTemporary(
  memory: WorkspaceMemoryRecord,
  untilRelease: string,
  markedBy: string,
  reason?: string,
): WorkspaceMemoryRecord {
  const clean = untilRelease.trim();
  if (!clean) throw new Error('Target release is required');
  const now = new Date().toISOString();
  const tags = Array.from(new Set([...memory.tags, 'temporary', `until-release:${clean}`]));
  return {
    ...memory,
    tags,
    updatedAt: now,
    temporaryUntilRelease: {
      untilRelease: clean,
      markedBy,
      markedAt: now,
      reason: reason?.trim() || undefined,
      status: 'active',
    },
  };
}

export function expireDecisionsForRelease(
  memories: readonly WorkspaceMemoryRecord[],
  workspaceId: string,
  landedRelease: string,
): { updated: WorkspaceMemoryRecord[]; expiredIds: string[] } {
  const now = new Date().toISOString();
  const expiredIds: string[] = [];
  const updated = memories.map((m) => {
    if (m.workspaceId !== workspaceId || !m.temporaryUntilRelease) return m;
    if (m.temporaryUntilRelease.status === 'expired_on_release') return m;
    if (!releaseHasLanded(landedRelease, m.temporaryUntilRelease.untilRelease)) return m;
    expiredIds.push(m.id);
    return {
      ...m,
      state: 'stale' as const,
      updatedAt: now,
      temporaryUntilRelease: {
        ...m.temporaryUntilRelease,
        status: 'expired_on_release' as const,
        expiredByRelease: landedRelease.trim(),
        expiredAt: now,
      },
    };
  });
  return { updated, expiredIds };
}
