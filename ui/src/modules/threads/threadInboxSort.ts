// OT-03.10: Independent sorting of pinned and active conversations.
// OT-03.11: Find conversations by a changed file's former name (rename history).
// Pure helpers — zero raw JSON.parse, deterministic tie-breakers, strict
// per-thread identity.
import type { InboxClass } from '../../lib/statusWords.ts';

export type PinnedSortMode = 'manual' | 'recent' | 'attention' | 'title';
export type ActiveSortMode = 'attention' | 'recent' | 'unread' | 'title';

export interface InboxSortPreferences {
  pinnedSort: PinnedSortMode;
  activeSort: ActiveSortMode;
  /** Optional explicit manual order of pinned thread IDs. */
  pinnedOrder: string[];
}

export interface SortableConversation {
  id: string;
  title: string;
  updatedAt: string;
  inboxClass: InboxClass;
  unread: boolean;
  pinned: boolean;
}

const VALID_PINNED_SORTS: ReadonlySet<string> = new Set(['manual', 'recent', 'attention', 'title']);
const VALID_ACTIVE_SORTS: ReadonlySet<string> = new Set(['attention', 'recent', 'unread', 'title']);
const CLASS_RANK: Record<InboxClass, number> = { needs: 0, working: 1, failed: 2, done: 3, rest: 4 };

export function defaultInboxSortPrefs(): InboxSortPreferences {
  return { pinnedSort: 'manual', activeSort: 'attention', pinnedOrder: [] };
}

export function sanitizeInboxSortPrefs(raw: Partial<InboxSortPreferences> | null | undefined): InboxSortPreferences {
  const pinnedSort: PinnedSortMode =
    typeof raw?.pinnedSort === 'string' && VALID_PINNED_SORTS.has(raw.pinnedSort)
      ? (raw.pinnedSort as PinnedSortMode)
      : 'manual';
  const activeSort: ActiveSortMode =
    typeof raw?.activeSort === 'string' && VALID_ACTIVE_SORTS.has(raw.activeSort)
      ? (raw.activeSort as ActiveSortMode)
      : 'attention';
  const pinnedOrder = Array.isArray(raw?.pinnedOrder)
    ? [...new Set(raw.pinnedOrder.filter((id): id is string => typeof id === 'string' && id.length > 0))]
    : [];
  return { pinnedSort, activeSort, pinnedOrder };
}

function compareRecencyDesc(a: SortableConversation, b: SortableConversation): number {
  const ta = Date.parse(a.updatedAt) || 0;
  const tb = Date.parse(b.updatedAt) || 0;
  if (ta !== tb) return tb - ta;
  return a.id.localeCompare(b.id);
}

function compareTitleAsc(a: SortableConversation, b: SortableConversation): number {
  const c = a.title.localeCompare(b.title, undefined, { sensitivity: 'base', numeric: true });
  return c !== 0 ? c : a.id.localeCompare(b.id);
}

/** OT-03.10: Sort pinned conversations independently of the active list. */
export function sortPinnedConversations<T extends SortableConversation>(
  pinned: readonly T[],
  mode: PinnedSortMode,
  manualOrder: readonly string[] = [],
): T[] {
  const out = [...pinned];
  if (mode === 'manual') {
    const pos = new Map(manualOrder.map((id, idx) => [id, idx] as const));
    out.sort((a, b) => {
      const ia = pos.get(a.id);
      const ib = pos.get(b.id);
      if (ia !== undefined || ib !== undefined) {
        if (ia === undefined) return 1;
        if (ib === undefined) return -1;
        if (ia !== ib) return ia - ib;
      }
      return compareRecencyDesc(a, b);
    });
    return out;
  }
  if (mode === 'recent') return out.sort(compareRecencyDesc);
  if (mode === 'title') return out.sort(compareTitleAsc);
  // 'attention'
  return out.sort((a, b) => (CLASS_RANK[a.inboxClass] - CLASS_RANK[b.inboxClass]) || compareRecencyDesc(a, b));
}

/** OT-03.10: Sort active (unpinned) conversations independently of pinned order. */
export function sortActiveConversations<T extends SortableConversation>(
  active: readonly T[],
  mode: ActiveSortMode,
): T[] {
  const out = [...active];
  if (mode === 'recent') return out.sort(compareRecencyDesc);
  if (mode === 'title') return out.sort(compareTitleAsc);
  if (mode === 'unread') {
    return out.sort((a, b) => (Number(b.unread) - Number(a.unread)) || compareRecencyDesc(a, b));
  }
  // 'attention'
  return out.sort((a, b) => (CLASS_RANK[a.inboxClass] - CLASS_RANK[b.inboxClass]) || compareRecencyDesc(a, b));
}

/** Partition and sort pinned vs active conversations with independent sort modes. */
export function sortInboxPartition<T extends SortableConversation>(
  conversations: readonly T[],
  prefs: InboxSortPreferences,
): { pinned: T[]; active: T[] } {
  const pinnedRaw: T[] = [];
  const activeRaw: T[] = [];
  for (const c of conversations) {
    (c.pinned ? pinnedRaw : activeRaw).push(c);
  }
  return {
    pinned: sortPinnedConversations(pinnedRaw, prefs.pinnedSort, prefs.pinnedOrder),
    active: sortActiveConversations(activeRaw, prefs.activeSort),
  };
}

// ── OT-03.11 · Find conversations by a changed file’s former name ──────────

export interface ThreadFileChangeHistory {
  threadId: string;
  currentPath: string;
  /** Immediate previous path (e.g. git rename `old_path`), or null. */
  oldPath?: string | null;
  /** Additional historical names across chained renames (`a.ts -> b.ts -> c.ts`). */
  formerNames?: readonly string[];
}

export interface FileRenameMatch {
  threadId: string;
  currentPath: string;
  matchedName: string;
  matchedViaFormerName: boolean;
  /** Human-readable badge shown on the sidebar/search row. */
  hint: string;
}

function normFile(p: string): string {
  return p.trim().replace(/\\/g, '/').replace(/^\.\//, '');
}

/** Build a normalized rename lookup index per thread, including chained renames. */
export function buildFileRenameIndex(
  entries: readonly ThreadFileChangeHistory[],
): Map<string, { currentPath: string; formerNames: string[] }[]> {
  const byThread = new Map<string, Map<string, Set<string>>>();

  for (const e of entries) {
    const cur = normFile(e.currentPath);
    if (!cur || !e.threadId) continue;
    let threadFiles = byThread.get(e.threadId);
    if (!threadFiles) {
      threadFiles = new Map();
      byThread.set(e.threadId, threadFiles);
    }
    let formers = threadFiles.get(cur);
    if (!formers) {
      formers = new Set();
      threadFiles.set(cur, formers);
    }
    if (e.oldPath) {
      const oldNorm = normFile(e.oldPath);
      if (oldNorm && oldNorm !== cur) formers.add(oldNorm);
    }
    for (const f of e.formerNames ?? []) {
      const fNorm = normFile(f);
      if (fNorm && fNorm !== cur) formers.add(fNorm);
    }
  }

  // Resolve transitive chained renames within each thread (`a -> b` and `b -> c` => `c` knows `a`).
  const result = new Map<string, { currentPath: string; formerNames: string[] }[]>();
  for (const [threadId, threadFiles] of byThread) {
    const reverseFormer = new Map<string, string[]>();
    for (const [cur, formers] of threadFiles) {
      reverseFormer.set(cur, [...formers]);
    }
    const list: { currentPath: string; formerNames: string[] }[] = [];
    for (const [cur, directFormers] of threadFiles) {
      const all = new Set<string>(directFormers);
      const stack = [...directFormers];
      while (stack.length > 0) {
        const prev = stack.pop()!;
        for (const older of reverseFormer.get(prev) ?? []) {
          if (older !== cur && !all.has(older)) {
            all.add(older);
            stack.push(older);
          }
        }
      }
      list.push({ currentPath: cur, formerNames: [...all] });
    }
    result.set(threadId, list);
  }
  return result;
}

/** Search conversations by current OR former file name (path or basename).
 *  Returns matches scoped to each thread with an explicit rename hint when matched
 *  via a former filename. */
export function findConversationsByFileName(
  query: string,
  entries: readonly ThreadFileChangeHistory[],
): FileRenameMatch[] {
  const needle = normFile(query).toLowerCase();
  if (!needle) return [];

  const index = buildFileRenameIndex(entries);
  const matches: FileRenameMatch[] = [];

  for (const [threadId, files] of index) {
    let best: FileRenameMatch | null = null;
    for (const f of files) {
      const curLower = f.currentPath.toLowerCase();
      if (curLower === needle || curLower.endsWith(`/${needle}`) || curLower.includes(needle)) {
        best = {
          threadId,
          currentPath: f.currentPath,
          matchedName: f.currentPath,
          matchedViaFormerName: false,
          hint: f.currentPath,
        };
        break;
      }
      for (const former of f.formerNames) {
        const formerLower = former.toLowerCase();
        if (formerLower === needle || formerLower.endsWith(`/${needle}`) || formerLower.includes(needle)) {
          best = {
            threadId,
            currentPath: f.currentPath,
            matchedName: former,
            matchedViaFormerName: true,
            hint: `Renamed from ${former} → ${f.currentPath}`,
          };
          break;
        }
      }
      if (best) break;
    }
    if (best) matches.push(best);
  }

  return matches;
}
