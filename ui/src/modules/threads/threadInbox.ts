// The Threads sidebar as an inbox: what each row says in one word, the
// workspace headings its rows keep their place under, and what the counts
// above the list add up. A thread's family (a lead and the threads opened
// from it) always stays together. Pure (unit/threadsInbox.test.ts); states
// come in from lib/status.ts, the words from lib/statusWords.ts.
import type { Session } from '../../lib/api/types';
import { placedRows, type FamilyRow } from './threadFamilies.ts';
import { perfCount } from '../../lib/perfCount.ts';
import { getCollator } from '../../lib/intlCache.ts';
import type { InboxClass } from '../../lib/statusWords.ts';
import { SCRATCH_ID } from '../../lib/stores/sessionBuckets.ts';
// The words themselves live in the shared vocabulary (lib/statusWords.ts);
// re-exported so the Threads call sites and specs keep one import.
export { elapsed, inboxClass, statusWord, subagentWord, waitingWord, type InboxClass } from '../../lib/statusWords.ts';

const RANK: Record<InboxClass, number> = { needs: 0, working: 1, failed: 2, done: 3, rest: 4 };

/** A thread whose own turn ended while an agent it started still works is working. */
export function threadInboxClass(cls: InboxClass, hasAgentWork: boolean): InboxClass {
  return hasAgentWork && cls !== 'needs' ? 'working' : cls;
}

/** The ⌘K switcher's sort key (lower first). The sidebar never sorts by it. */
export function inboxScore(cls: InboxClass): number {
  return RANK[cls];
}

/** The thread at the top of each one's family, within `list`. */
function familyRoots(list: readonly Session[], parentOf: (s: Session) => string | null): (s: Session) => Session {
  const byId = new Map(list.map((s) => [s.id, s] as const));
  return (s) => {
    let cur = s;
    const seen = new Set<string>();
    for (;;) {
      const p = parentOf(cur);
      const next = p && p !== cur.id && !seen.has(p) ? byId.get(p) : undefined;
      if (!next) return cur;
      seen.add(cur.id);
      cur = next;
    }
  };
}

export interface WorkspaceSection {
  /** The workspace's id. */
  key: string;
  label: string;
  count: number;
  rows: FamilyRow[];
}

const noWorkspace = (key: string): boolean => key === '' || key === SCRATCH_ID;

/** The list under its workspace headings: headings by name with "No
 *  workspace" last, rows newest created first. Nothing about a thread's state
 *  is read, so a row keeps its place when its agent starts, stops or asks. A
 *  family sits in its lead's workspace. */
export function workspaceSections(
  list: readonly Session[],
  parentOf: (s: Session) => string | null,
  labelOf: (workspaceId: string) => string,
  folded: (id: string) => boolean = () => false,
): WorkspaceSection[] {
  perfCount('workspaceSections');
  const rootOf = familyRoots(list, parentOf);
  const byWorkspace = new Map<string, Session[]>();
  for (const s of list) {
    const key = rootOf(s).workspace_id ?? '';
    const rows = byWorkspace.get(key);
    if (rows) rows.push(s);
    else byWorkspace.set(key, [s]);
  }
  const { compare } = getCollator();
  return [...byWorkspace]
    .map(([key, items]) => ({ key, label: labelOf(key), count: items.length, rows: placedRows(items, parentOf, folded) }))
    .sort((a, b) => Number(noWorkspace(a.key)) - Number(noWorkspace(b.key)) || compare(a.label, b.label) || compare(a.key, b.key));
}

/** How many families need you and how many work. A lead and its agents count once. */
export function familyCounts(
  list: readonly Session[],
  parentOf: (s: Session) => string | null,
  needs: (s: Session) => boolean,
  works: (s: Session) => boolean,
): { needs: number; working: number } {
  const rootOf = familyRoots(list, parentOf);
  const waiting = new Set<string>();
  const working = new Set<string>();
  for (const s of list) {
    if (needs(s)) waiting.add(rootOf(s).id);
    else if (works(s)) working.add(rootOf(s).id);
  }
  return { needs: waiting.size, working: working.size };
}

/** Keep an unpinned child with its pinned family. Explicitly pinned children
 *  still have their own row when the parent isn't in Pinned. */
export function splitPinnedFamilies(
  list: readonly Session[],
  pins: readonly Session[],
  parentOf: (s: Session) => string | null,
): { pinned: Session[]; main: Session[] } {
  const byId = new Map([...list, ...pins].map((s) => [s.id, s]));
  const pinnedIds = new Set(pins.map((s) => s.id));
  const pinned = [...pins];
  const main: Session[] = [];
  for (const s of list) {
    if (pinnedIds.has(s.id)) continue;
    const visited = new Set([s.id]);
    let item: Session | undefined = s;
    let belongsWithPin = false;
    while (item) {
      const parent = parentOf(item);
      if (!parent || visited.has(parent)) break;
      if (pinnedIds.has(parent)) {
        belongsWithPin = true;
        break;
      }
      visited.add(parent);
      item = byId.get(parent);
    }
    (belongsWithPin ? pinned : main).push(s);
  }
  return { pinned, main };
}

export function filterFolded(rows: readonly FamilyRow[], folded: (id: string) => boolean): FamilyRow[] {
  const hidden = new Set<string>();
  const out: FamilyRow[] = [];
  for (const row of rows) {
    const visible = !hidden.has(row.session.id);
    if (visible) out.push(row);
    if (row.kids.length && (!visible || folded(row.session.id))) for (const child of row.kids) hidden.add(child);
  }
  return out;
}

/** History and the live inbox have independent scroll containers. */
export function threadScrollRoot(node: Element): Element | null {
  return node.closest('.th-scroll, .th-folds .th-list');
}

/** Follow the rendered rows, including lazy groups' own folds and page limits. */
export function observeThreadRows(body: HTMLElement, setOrder: (ids: string[]) => void, setSelectionOrder?: (ids: string[]) => void): () => void {
  const syncOrder = (): void => {
    const rows = [...body.querySelectorAll<HTMLElement>('[data-thread-nav-id]')];
    setOrder([...new Set(rows.map((row) => row.dataset.threadNavId!))]);
    if (setSelectionOrder) {
      const selectable = body.querySelectorAll<HTMLElement>('[data-thread-row-id]');
      setSelectionOrder([...new Set([...selectable].map((row) => row.dataset.threadRowId!))]);
    }
  };
  syncOrder();
  const rowSelector = '[data-thread-nav-id], [data-thread-row-id]';
  const hasRow = (node: Node): boolean => node instanceof Element && (node.matches(rowSelector) || !!node.querySelector(rowSelector));
  const observer = new MutationObserver((changes) => {
    // Status text, clocks and hover actions must not rescan the entire inbox.
    if (changes.some((change) => change.type === 'attributes' || [...change.addedNodes, ...change.removedNodes].some(hasRow))) syncOrder();
  });
  observer.observe(body, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-thread-nav-id', 'data-thread-row-id'] });
  return () => observer.disconnect();
}

/** Finished unread ("Done") across reloads and devices: the last turn ended
 *  after the person last had the thread in front of them (`meta.thread_seen_at`).
 *  A thread never seen on any device counts as read (no flood of "Done"). */
export function unseen(endedIso: string | null | undefined, seenIso: unknown): boolean {
  if (!endedIso || typeof seenIso !== 'string') return false;
  const ended = Date.parse(endedIso);
  const seen = Date.parse(seenIso);
  return Number.isFinite(ended) && Number.isFinite(seen) && ended > seen;
}

/** The meta writes that move this browser's old local pins / History onto
 *  the threads themselves — only for threads that still exist. */
export function migrationPatches(
  pins: readonly string[],
  history: readonly string[],
  exists: (id: string) => boolean,
): [string, { thread_pinned?: true; thread_history?: true }][] {
  const out = new Map<string, { thread_pinned?: true; thread_history?: true }>();
  for (const id of pins) if (exists(id)) out.set(id, { ...out.get(id), thread_pinned: true });
  for (const id of history) if (exists(id)) out.set(id, { ...out.get(id), thread_history: true });
  return [...out];
}

