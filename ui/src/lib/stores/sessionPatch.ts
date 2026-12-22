// Session-list patching — the PURE half (no runes) so `node --test` can
// exercise it; used by the workspace store's session events.
import type { Id, Session, WorkspaceWithRole } from '../api/types';
import { statusSourceOf, type ProviderFamilyMeta } from '../providerRegistry.ts';

/** Events received after one session read started. A complete row may
 *  create membership. A field update never creates or revives a session. */
export type SessionChange = Session | Pick<Partial<Session>, 'status' | 'last_active_at' | 'prompt_waiting' | 'waiting' | 'working_agents' | 'waits_for_command' | 'title' | 'meta'> | null;
export type SessionUpdates = Map<Id, SessionChange>;

type WaitingFields = Required<Pick<Session, 'prompt_waiting' | 'waiting'>>;
export const NOT_WAITING: WaitingFields = { prompt_waiting: false, waiting: null };

/** The row fields a `session_attention` event sets, or null for the reasons
 *  that say nothing about what is open on the session now (a notice). */
export function waitingChange(ev: { reason: string; text?: string }): WaitingFields | null {
  switch (ev.reason) {
    case 'prompt_open':
      return { prompt_waiting: true, waiting: { kind: 'approval', text: null } };
    case 'question_open':
      return { prompt_waiting: false, waiting: { kind: 'question', text: ev.text ?? null } };
    case 'prompt_closed':
    case 'question_closed':
      return NOT_WAITING;
    default:
      return null;
  }
}

/** The row fields a new status ends: a session waits on you only while it is
 *  idle (a question open beside working agents is sent again), and has working
 *  agents or a command of its own only while it is `working`. */
export function statusEnds(status: string): Pick<Partial<Session>, 'prompt_waiting' | 'waiting' | 'working_agents' | 'waits_for_command'> {
  return { ...(status === 'idle' ? {} : NOT_WAITING), ...(status === 'working' ? {} : { working_agents: 0, waits_for_command: false }) };
}

/** The row fields a `session_agents` event sets (a list leaves out 0 and false). */
export function agentsChange(ev: { working_agents: number; waits_for_command?: boolean }): Pick<Session, 'working_agents' | 'waits_for_command'> {
  return { working_agents: ev.working_agents, waits_for_command: ev.waits_for_command ?? false };
}

/** `s` with its `status_source`: create, resume and archive answers (and their
 *  events) carry the bare row, which would read Idle until the next list load. */
export function withStatusSource(s: Session, meta: Partial<ProviderFamilyMeta> | null | undefined): Session {
  const status_source = s.status_source ?? statusSourceOf(s, meta);
  return status_source === s.status_source ? s : { ...s, status_source };
}

export function recordSessionChange(updates: SessionUpdates, id: Id, change: SessionChange): void {
  const prev = updates.get(id);
  if (prev === null) return; // session_removed is final
  updates.set(id, change === null || 'id' in change ? change : { ...prev, ...change });
}

/** Replay into the requested scope only. Newly arrived rows are absent
 *  from older snapshots, and archive/restore can move a row between lists. */
export function replaySessionChanges(rows: Session[], updates: SessionUpdates, admit: (row: Session) => boolean): Session[] {
  if (!updates.size) return rows;
  const remaining = new Map(updates);
  const next: Session[] = [];
  for (const row of rows) {
    const change = remaining.get(row.id);
    remaining.delete(row.id);
    if (change === null || (change && 'id' in change && !admit(change))) continue;
    next.push(change ? { ...row, ...change } : row);
  }
  for (const change of remaining.values()) {
    if (change && 'id' in change && admit(change)) next.push(change);
  }
  return next;
}

/** `list` with the item `id` replaced by `patch(item)` — or the SAME array when
 *  the id isn't in it or the patch returns the item unchanged. Session events
 *  used to `.map()` both session lists unconditionally; every new array re-ran
 *  ~15 deriveds (sorted channel / other-workspace groups…), the palette
 *  registry and the notification rows, even for a session in neither list. */
export function patchSessionIn<T extends { id: string }>(list: T[], id: string, patch: (s: T) => T): T[] {
  const i = list.findIndex((s) => s.id === id);
  if (i < 0) return list;
  const cur = list[i];
  const next = patch(cur);
  if (next === cur) return list;
  const out = list.slice();
  out[i] = next;
  return out;
}

/** A queued `session_status` write: the new status and the `last_active_at`
 *  the daemon stamped with it (perf R6 — status bursts are coalesced). */
export interface StatusPatch {
  status: string;
  at: string;
}

/** `list` with every row named in `pending` re-stamped (status +
 *  `last_active_at`) in ONE pass — or the SAME array when none is in it. A
 *  burst of N `session_status` events used to replace `sessions` N times, each
 *  rebuilding the id map and the sidebar buckets. */
export function applyStatusPatches<T extends { id: string; status: string; last_active_at: string }>(
  list: T[],
  pending: ReadonlyMap<string, StatusPatch>,
): T[] {
  if (pending.size === 0) return list;
  let out: T[] | null = null;
  for (let i = 0; i < list.length; i++) {
    const p = pending.get(list[i].id);
    if (!p) continue;
    out ??= list.slice();
    out[i] = { ...list[i], status: p.status, last_active_at: p.at };
  }
  return out ?? list;
}

/** Ids of `statusMap` entries to drop: not a loaded row (`known`) and not
 *  live (`working`/`running` — a panel watching a background session it
 *  fetched itself keeps its live dot). Without this the map kept an entry for
 *  every session id an event ever named (~100 review agents a day). */
export function staleStatusIds(statusMap: Record<string, string>, known: ReadonlySet<string>): string[] {
  const out: string[] = [];
  for (const [id, st] of Object.entries(statusMap)) {
    if (!known.has(id) && st !== 'working' && st !== 'running') out.push(id);
  }
  return out;
}

/** Whether a background (non-shown) row that just EXITED can leave the live
 *  list (perf R2): nothing on screen holds it (tab / pane / in-flight fetch).
 *  Its owning panel — a PR/commit draft, a run's agents — has the id from its
 *  own request by then, and a refresh drops exited background rows anyway
 *  (`pinnedIds` skips them). */
export function canDropExited(id: string, held: { tabs: readonly string[]; panes: readonly string[]; ensuring: ReadonlySet<string> }): boolean {
  return !held.tabs.includes(id) && !held.panes.includes(id) && !held.ensuring.has(id);
}

/** Accept discovery's current roles and remote edits, preserving the fields
 *  changed and the workspaces created or removed here during that GET. */
export function mergeWorkspaceDiscovery(
  before: WorkspaceWithRole[], now: WorkspaceWithRole[], rows: WorkspaceWithRole[],
): WorkspaceWithRole[] {
  const previous = new Map(before.map(w => [w.id, w]));
  const current = new Map(now.map(w => [w.id, w]));
  const merged = new Map<Id, WorkspaceWithRole>();
  for (const row of rows) {
    const old = previous.get(row.id);
    const local = current.get(row.id);
    if (old && !local) continue;
    const next = { ...row };
    if (old && local) {
      if (old.name !== local.name) next.name = local.name;
      if (old.root_path !== local.root_path) next.root_path = local.root_path;
      if (old.settings !== local.settings) next.settings = local.settings;
    }
    merged.set(row.id, next);
  }
  for (const w of now) if (!previous.has(w.id)) merged.set(w.id, w);
  return [...merged.values()];
}
