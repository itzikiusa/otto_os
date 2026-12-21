// The Threads sidebar as an inbox (T3 Code's thread inbox, re-done in
// Otto's idiom): what each row says in one word, which threads leave the
// main list for the "Working" fold, and the order the main list keeps —
// needs you (Approval, Question), then Failed, then finished-unread (Done),
// then the time the thread last came back to you, newest first. A thread's
// family (a lead and the threads opened from it) always moves together.
// Pure (unit/threadsInbox.test.ts); states come in from lib/status.ts, the
// words from lib/statusWords.ts.
import type { Session } from '../../lib/api/types';
import { inboxOrder, type FamilyRow } from './threadFamilies.ts';
import { perfCount } from '../../lib/perfCount.ts';
import type { InboxClass } from '../../lib/statusWords.ts';
// The words themselves live in the shared vocabulary (lib/statusWords.ts);
// re-exported so the Threads call sites and specs keep one import.
export { elapsed, inboxClass, statusWord, subagentWord, waitingWord, type InboxClass } from '../../lib/statusWords.ts';

const RANK: Record<InboxClass, number> = { needs: 0, working: 1, failed: 2, done: 3, rest: 4 };

export function threadInboxClass(cls: InboxClass, flowStatus: string | undefined, hasAgentWork: boolean): InboxClass {
  if (flowStatus === 'waiting_input') return 'needs';
  if (flowStatus === 'failed') return 'failed';
  if (cls === 'needs') return cls;
  return hasAgentWork || flowStatus === 'running' || flowStatus === 'queued'
    ? 'working' : cls;
}

/** The main list's sort key (lower first; ties go to the most recent). */
export function inboxScore(cls: InboxClass): number {
  return RANK[cls];
}

/** The main list and the Working fold, each in inbox order with families
 *  nested (threadFamilies.ts). A family goes to Working when one of its
 *  members works, including families with a waiting member. */
export function inboxSections(
  list: readonly Session[],
  classOf: (s: Session) => InboxClass,
  parentOf: (s: Session) => string | null,
  folded: (id: string) => boolean = () => false,
  /** When the thread last came back to the person (ISO, newest first). */
  at?: (s: Session) => string,
  // The sidebar rebuilds its main list after splitting off Pinned and History.
  workingOnly = false,
): { main: FamilyRow[]; working: FamilyRow[] } {
  perfCount('inboxSections');
  const byId = new Map(list.map((s) => [s.id, s] as const));
  const rootOf = (s: Session): string => {
    let cur = s;
    const seen = new Set<string>();
    for (;;) {
      const p = parentOf(cur);
      const next = p && p !== cur.id && !seen.has(p) ? byId.get(p) : undefined;
      if (!next) return cur.id;
      seen.add(cur.id);
      cur = next;
    }
  };
  const cls = new Map(list.map((s) => [s.id, classOf(s)] as const));
  const working = new Set(list.filter((s) => cls.get(s.id) === 'working').map(rootOf));
  if (workingOnly && !working.size) return { main: [], working: [] };
  const score = (s: Session): number => RANK[cls.get(s.id)!];
  const mainList: Session[] = [];
  const workList: Session[] = [];
  for (const s of list) (working.has(rootOf(s)) ? workList : mainList).push(s);
  return {
    main: workingOnly ? [] : inboxOrder(mainList, score, parentOf, folded, at),
    working: inboxOrder(workList, score, parentOf, folded, at),
  };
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

export {
  buildFileRenameIndex,
  defaultInboxSortPrefs,
  findConversationsByFileName,
  sanitizeInboxSortPrefs,
  sortActiveConversations,
  sortInboxPartition,
  sortPinnedConversations,
  type ActiveSortMode,
  type FileRenameMatch,
  type InboxSortPreferences,
  type PinnedSortMode,
  type SortableConversation,
  type ThreadFileChangeHistory,
} from './threadInboxSort.ts';
