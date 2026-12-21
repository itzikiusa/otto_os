// Sidebar sort partition preferences (OT-03.10) & live file rename index
// builder (OT-03.11) extracted from ThreadSidebar.svelte so ThreadSidebar
// stays cleanly under 800 LOC and these helpers are directly unit-testable.

import type { RepoStatusResp, Session } from '../../lib/api/types.ts';
import type { MenuItem } from '../../lib/contextmenu.svelte.ts';
import { safeJsonParse } from '../../lib/safeJson.ts';
import type { InboxClass } from '../../lib/statusWords.ts';
import type { FamilyRow } from './threadFamilies.ts';
import {
  findConversationsByFileName,
  sanitizeInboxSortPrefs,
  sortInboxPartition,
  type ActiveSortMode,
  type InboxSortPreferences,
  type PinnedSortMode,
  type ThreadFileChangeHistory,
} from './threadInbox.ts';
import type { RuntimeProjection } from './runtime/projection.ts';

const SORT_PREFS_KEY = 'otto_threads_inbox_sort_v1';

export function loadInboxSortPrefs(): InboxSortPreferences {
  const raw =
    typeof localStorage !== 'undefined'
      ? safeJsonParse<Partial<InboxSortPreferences> | null>(localStorage.getItem(SORT_PREFS_KEY), null)
      : null;
  return sanitizeInboxSortPrefs(raw);
}

export function saveInboxSortPrefs(prefs: InboxSortPreferences): void {
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(SORT_PREFS_KEY, JSON.stringify(prefs));
  } catch { /* ignore */ }
}

/** Order family roots in pinned or active list via `sortInboxPartition` while
 *  keeping every nested child row directly under its root. */
export function orderFamilyRowsByPartition(
  rows: readonly FamilyRow[],
  pinned: boolean,
  sortPrefs: InboxSortPreferences,
  classOf: (s: Session) => InboxClass,
  isUnread: (s: Session) => boolean,
  cameBack: (s: Session) => string,
): FamilyRow[] {
  const groups: { root: FamilyRow; members: FamilyRow[] }[] = [];
  for (const r of rows) {
    if (!r.child || groups.length === 0) groups.push({ root: r, members: [r] });
    else groups[groups.length - 1].members.push(r);
  }
  const sortable = groups.map((g) => ({
    id: g.root.session.id,
    title: g.root.session.title,
    updatedAt: cameBack(g.root.session) || g.root.session.created_at,
    inboxClass: classOf(g.root.session),
    unread: isUnread(g.root.session),
    pinned,
    group: g,
  }));
  const sorted = sortInboxPartition(sortable, sortPrefs);
  const list = pinned ? sorted.pinned : sorted.active;
  return list.flatMap((entry) => entry.group.members);
}

function normalizeRelPath(raw: string | null | undefined, cwd?: string | null): string {
  if (!raw) return '';
  let clean = raw.trim().replace(/\\/g, '/').replace(/^['"`]+|['"`]+$/g, '');
  if (!clean) return '';
  const root = cwd?.trim().replace(/\\/g, '/').replace(/\/+$/, '') ?? '';
  if (root && clean.startsWith(`${root}/`)) clean = clean.slice(root.length + 1);
  clean = clean.replace(/^\.\//, '');
  return clean;
}

function collectThreadTouchedPaths(
  s: Session,
  proj: RuntimeProjection | undefined,
): Set<string> {
  const touched = new Set<string>();
  const add = (p: string | null | undefined): void => {
    const norm = normalizeRelPath(p, s.cwd);
    if (norm) touched.add(norm.toLowerCase());
  };

  if (proj) {
    for (const it of proj.items) {
      if (it.type === 'file_change') {
        const extra = it as typeof it & { old_path?: string | null; from_path?: string | null; former_names?: string[] };
        add(it.file_name);
        add(extra.old_path);
        add(extra.from_path);
        if (Array.isArray(extra.former_names)) {
          for (const fn of extra.former_names) add(fn);
        }
      } else if (it.type === 'dynamic_tool' && it.input && typeof it.input === 'object') {
        const inp = it.input as Record<string, unknown>;
        for (const k of ['path', 'file_path', 'old_path', 'new_path', 'from_path', 'to_path', 'source', 'destination']) {
          if (typeof inp[k] === 'string') add(inp[k] as string);
        }
      } else if (it.type === 'command_execution' && it.status !== 'failed') {
        const m = /\b(?:git\s+)?mv\s+(?:-[a-zA-Z]+\s+)*("[^"]+"|'[^']+'|\S+)\s+("[^"]+"|'[^']+'|\S+)/.exec(it.input ?? '');
        if (m) {
          add(m[1]);
          add(m[2]);
        }
      }
    }
  }

  const meta = s.meta as {
    renamed_files?: { currentPath?: string; oldPath?: string; formerNames?: string[] }[];
    changed_files?: string[];
    touched_files?: string[];
  } | null | undefined;
  if (Array.isArray(meta?.renamed_files)) {
    for (const mr of meta.renamed_files) {
      add(mr?.currentPath);
      add(mr?.oldPath);
      if (Array.isArray(mr?.formerNames)) {
        for (const fn of mr.formerNames) add(fn);
      }
    }
  }
  if (Array.isArray(meta?.changed_files)) {
    for (const f of meta.changed_files) add(f);
  }
  if (Array.isArray(meta?.touched_files)) {
    for (const f of meta.touched_files) add(f);
  }
  return touched;
}

function threadMatchesRepoPath(touched: ReadonlySet<string>, repoRelPath: string): boolean {
  if (touched.size === 0) return false;
  const target = normalizeRelPath(repoRelPath).toLowerCase();
  if (!target) return false;
  if (touched.has(target)) return true;
  for (const p of touched) {
    if (p.endsWith(`/${target}`) || target.endsWith(`/${p}`)) return true;
  }
  return false;
}

/** Collect the sidebar's per-conversation file rename records from runtime
 *  projection `file_change` items, thread metadata, and git status renames
 *  backed by thread-specific change evidence (OT-03.11).
 *  Siblings sharing one checkout never inherit another thread's rename. */
export function buildSidebarRenameIndex(
  liveThreads: readonly Session[],
  repoForCwd: (cwd: string) => { id: string } | null,
  statusById: Readonly<Record<string, RepoStatusResp | null | undefined>>,
  projections: Readonly<Record<string, RuntimeProjection | undefined>>,
): ThreadFileChangeHistory[] {
  const records: ThreadFileChangeHistory[] = [];
  for (const s of liveThreads) {
    const proj = projections[s.id];
    const touched = collectThreadTouchedPaths(s, proj);

    const repo = s.cwd ? repoForCwd(s.cwd) : null;
    const changes = repo ? (statusById[repo.id]?.changes ?? []) : [];
    for (const ch of changes) {
      const oldPath = ch.orig_path;
      if (!oldPath || oldPath === ch.path) continue;
      // Require thread-specific change or rename evidence before attributing a
      // repository rename to this conversation (OT-03.11).
      if (threadMatchesRepoPath(touched, ch.path) || threadMatchesRepoPath(touched, oldPath)) {
        records.push({ threadId: s.id, currentPath: ch.path, oldPath });
      }
    }
    if (proj) {
      for (const it of proj.items) {
        if (it.type !== 'file_change') continue;
        const extra = it as typeof it & { old_path?: string | null; from_path?: string | null; former_names?: string[] };
        const oldPath = extra.old_path ?? extra.from_path ?? null;
        if (oldPath || extra.former_names?.length) {
          records.push({ threadId: s.id, currentPath: it.file_name, oldPath, formerNames: extra.former_names });
        }
      }
    }
    const metaRenames = (s.meta as { renamed_files?: { currentPath?: string; oldPath?: string; formerNames?: string[] }[] } | null | undefined)?.renamed_files;
    if (Array.isArray(metaRenames)) {
      for (const mr of metaRenames) {
        if (mr?.currentPath) records.push({ threadId: s.id, currentPath: mr.currentPath, oldPath: mr.oldPath ?? null, formerNames: mr.formerNames });
      }
    }
  }
  return records;
}

export function matchingRenamedThreadIds(
  renameRecords: readonly ThreadFileChangeHistory[],
  query: string,
): Set<string> | null {
  if (!query || renameRecords.length === 0) return null;
  return new Set(findConversationsByFileName(query, renameRecords).map((m) => m.threadId));
}

export function inboxSortMenuItems(
  prefs: InboxSortPreferences,
  setPinned: (m: PinnedSortMode) => void,
  setActive: (m: ActiveSortMode) => void,
): MenuItem[] {
  return [
    { label: 'Pinned: Manual order', checked: prefs.pinnedSort === 'manual', action: () => setPinned('manual') },
    { label: 'Pinned: Recent', checked: prefs.pinnedSort === 'recent', action: () => setPinned('recent') },
    { label: 'Pinned: Needs attention', checked: prefs.pinnedSort === 'attention', action: () => setPinned('attention') },
    { label: 'Pinned: Title (A–Z)', checked: prefs.pinnedSort === 'title', action: () => setPinned('title') },
    { separator: true },
    { label: 'Active: Needs attention', checked: prefs.activeSort === 'attention', action: () => setActive('attention') },
    { label: 'Active: Recent', checked: prefs.activeSort === 'recent', action: () => setActive('recent') },
    { label: 'Active: Unread first', checked: prefs.activeSort === 'unread', action: () => setActive('unread') },
    { label: 'Active: Title (A–Z)', checked: prefs.activeSort === 'title', action: () => setActive('title') },
  ];
}
