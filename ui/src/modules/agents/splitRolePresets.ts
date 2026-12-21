// Pass 5 named split arrangements by repository role (OT-05.21).
//
// Lets operators name split layouts with explicit repository roles per pane
// (e.g. "Backend + Frontend", "API + Worker + Tests"), persist them safely via
// safeJsonParseArray (never raw JSON.parse), match live sessions to their
// assigned repository role when applying an arrangement, and display calm role
// labels on each split pane without altering session identity or duplicating
// commands across reconnects.

import { safeJsonParseArray } from '../../lib/safeJson.ts';
import type { Preset } from '../../lib/stores/splitLayout.ts';

export const LS_ROLE_ARRANGEMENTS = 'otto_split_role_arrangements_v1';

export type BuiltinRepoRole =
  | 'frontend'
  | 'backend'
  | 'api'
  | 'worker'
  | 'tests'
  | 'infra'
  | 'docs'
  | 'logs';

export interface SplitRoleSlot {
  /** Role label shown calmly on the pane (e.g. "Backend", "Frontend", "Tests"). */
  role: string;
  /** Optional repository or worktree path/name hint used to match sessions cleanly. */
  repoHint?: string;
  /** Optional last bound session id (preferred when still alive). */
  sessionId?: string;
}

export interface NamedSplitArrangement {
  id: string;
  name: string;
  preset: Preset;
  slots: SplitRoleSlot[];
  updatedAtMs: number;
}

export interface SessionRoleCandidate {
  id: string;
  name: string;
  cwd?: string | null;
  branch?: string | null;
}

export interface RoleAssignmentMatch {
  slotIndex: number;
  role: string;
  sessionId: string | null;
  matchedBy: 'session_id' | 'repo_hint' | 'role_name' | 'fallback' | 'unassigned';
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function defaultStorage(): StorageLike | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

export function normalizeRoleLabel(role: string): string {
  return role.trim().replace(/\s+/g, ' ').slice(0, 32);
}

/**
 * Match live sessions to the slots of a named split arrangement by:
 *   1. Exact previously-bound `sessionId` (if still open),
 *   2. `repoHint` matching session cwd / branch / name,
 *   3. `role` keyword matching session name / cwd / branch,
 *   4. Remaining open sessions in reading order (never duplicating a session
 *      across two distinct role slots).
 */
export function matchSessionsToRoleArrangement(
  arrangement: NamedSplitArrangement,
  sessions: readonly SessionRoleCandidate[],
): RoleAssignmentMatch[] {
  const used = new Set<string>();
  const results: RoleAssignmentMatch[] = arrangement.slots.map((slot, idx) => ({
    slotIndex: idx,
    role: slot.role,
    sessionId: null,
    matchedBy: 'unassigned',
  }));

  // Pass 1: exact sessionId match
  for (let i = 0; i < arrangement.slots.length; i++) {
    const sid = arrangement.slots[i].sessionId;
    if (sid && !used.has(sid) && sessions.some((s) => s.id === sid)) {
      used.add(sid);
      results[i] = { slotIndex: i, role: arrangement.slots[i].role, sessionId: sid, matchedBy: 'session_id' };
    }
  }

  // Pass 2: repoHint match (cwd, branch, or session name)
  for (let i = 0; i < arrangement.slots.length; i++) {
    if (results[i].sessionId) continue;
    const hint = arrangement.slots[i].repoHint?.trim().toLowerCase();
    if (!hint) continue;
    const hit = sessions.find(
      (s) =>
        !used.has(s.id) &&
        ((s.cwd && s.cwd.toLowerCase().includes(hint)) ||
          (s.branch && s.branch.toLowerCase().includes(hint)) ||
          s.name.toLowerCase().includes(hint)),
    );
    if (hit) {
      used.add(hit.id);
      results[i] = { slotIndex: i, role: arrangement.slots[i].role, sessionId: hit.id, matchedBy: 'repo_hint' };
    }
  }

  // Pass 3: role label keyword match
  for (let i = 0; i < arrangement.slots.length; i++) {
    if (results[i].sessionId) continue;
    const roleLower = arrangement.slots[i].role.trim().toLowerCase();
    if (!roleLower) continue;
    const hit = sessions.find(
      (s) =>
        !used.has(s.id) &&
        (s.name.toLowerCase().includes(roleLower) ||
          (s.cwd && s.cwd.toLowerCase().includes(roleLower)) ||
          (s.branch && s.branch.toLowerCase().includes(roleLower))),
    );
    if (hit) {
      used.add(hit.id);
      results[i] = { slotIndex: i, role: arrangement.slots[i].role, sessionId: hit.id, matchedBy: 'role_name' };
    }
  }

  // Pass 4: remaining unassigned slots get remaining sessions in order
  for (let i = 0; i < arrangement.slots.length; i++) {
    if (results[i].sessionId) continue;
    const next = sessions.find((s) => !used.has(s.id));
    if (next) {
      used.add(next.id);
      results[i] = { slotIndex: i, role: arrangement.slots[i].role, sessionId: next.id, matchedBy: 'fallback' };
    }
  }

  return results;
}

/**
 * Persistence and active-role manager for repository-role named split
 * arrangements (OT-05.21).
 */
export class SplitRoleRegistry {
  private arrangements: NamedSplitArrangement[] = [];
  private activeArrangementId: string | null = null;
  private readonly paneRoles = new Map<string, string>();
  private readonly storage: StorageLike | null;
  private readonly now: () => number;

  constructor(opts?: { storage?: StorageLike | null; now?: () => number }) {
    this.storage = opts?.storage !== undefined ? opts.storage : defaultStorage();
    this.now = opts?.now ?? (() => Date.now());
    this.load();
  }

  private load(): void {
    if (!this.storage) return;
    try {
      const raw = this.storage.getItem(LS_ROLE_ARRANGEMENTS);
      const parsed = safeJsonParseArray<unknown>(raw, []);
      this.arrangements = parsed.filter(isValidArrangement);
    } catch {
      this.arrangements = [];
    }
  }

  private persist(): void {
    if (!this.storage) return;
    try {
      this.storage.setItem(LS_ROLE_ARRANGEMENTS, JSON.stringify(this.arrangements));
    } catch {
      /* private mode */
    }
  }

  list(): readonly NamedSplitArrangement[] {
    return this.arrangements.map((a) => ({
      ...a,
      slots: a.slots.map((s) => ({ ...s })),
    }));
  }

  get activeId(): string | null {
    return this.activeArrangementId;
  }

  save(opts: {
    id?: string;
    name: string;
    preset: Preset;
    slots: SplitRoleSlot[];
  }): NamedSplitArrangement {
    const cleanName = opts.name.trim().slice(0, 64) || 'Untitled arrangement';
    const cleanSlots = opts.slots
      .map((s) => ({
        role: normalizeRoleLabel(s.role) || 'Pane',
        ...(s.repoHint?.trim() ? { repoHint: s.repoHint.trim() } : {}),
        ...(s.sessionId ? { sessionId: s.sessionId } : {}),
      }))
      .slice(0, 8);
    const id = opts.id ?? `role-arr-${this.now()}-${Math.random().toString(36).slice(2, 7)}`;
    const record: NamedSplitArrangement = {
      id,
      name: cleanName,
      preset: opts.preset,
      slots: cleanSlots,
      updatedAtMs: this.now(),
    };
    const idx = this.arrangements.findIndex((a) => a.id === id);
    if (idx >= 0) this.arrangements[idx] = record;
    else this.arrangements.push(record);
    this.persist();
    return { ...record, slots: record.slots.map((s) => ({ ...s })) };
  }

  rename(id: string, nextName: string): boolean {
    const clean = nextName.trim().slice(0, 64);
    if (!clean) return false;
    const target = this.arrangements.find((a) => a.id === id);
    if (!target) return false;
    target.name = clean;
    target.updatedAtMs = this.now();
    this.persist();
    return true;
  }

  remove(id: string): boolean {
    const idx = this.arrangements.findIndex((a) => a.id === id);
    if (idx < 0) return false;
    this.arrangements.splice(idx, 1);
    if (this.activeArrangementId === id) this.activeArrangementId = null;
    this.persist();
    return true;
  }

  /** Assign role badges to mounted session IDs from an applied arrangement. */
  applyBindings(arrangementId: string, matches: readonly RoleAssignmentMatch[]): void {
    this.activeArrangementId = arrangementId;
    this.paneRoles.clear();
    for (const m of matches) {
      if (m.sessionId) {
        this.paneRoles.set(m.sessionId, m.role);
      }
    }
  }

  /** Explicitly set or update the repository role badge for one session pane. */
  setSessionRole(sessionId: string, role: string | null): void {
    const clean = role ? normalizeRoleLabel(role) : '';
    if (!clean) this.paneRoles.delete(sessionId);
    else this.paneRoles.set(sessionId, clean);
  }

  roleForSession(sessionId: string): string | null {
    return this.paneRoles.get(sessionId) ?? null;
  }
}

function isValidArrangement(v: unknown): v is NamedSplitArrangement {
  if (!v || typeof v !== 'object') return false;
  const o = v as Record<string, unknown>;
  return (
    typeof o.id === 'string' &&
    typeof o.name === 'string' &&
    typeof o.preset === 'string' &&
    Array.isArray(o.slots) &&
    o.slots.every(
      (s) => s && typeof s === 'object' && typeof (s as Record<string, unknown>).role === 'string',
    )
  );
}

export const splitRoleRegistry = new SplitRoleRegistry();
