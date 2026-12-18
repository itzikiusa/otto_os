import { getCollator } from '../../lib/intlCache.ts';
// Pure workflow-group definitions, story filtering/tagging, tree traversal, and menu builders for ProductPage.
import type { IconName } from '../../lib/components/Icon.svelte';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import type { TreeNode } from '../../lib/stores/product.svelte';
import type { ProductStory, TreeKind } from './types';

export type ProductSub = { id: string; label: string };
export type ProductGroup = { id: string; label: string; icon: IconName; subs: ProductSub[] };

export const TABS_HIDDEN_FOR_DOC = new Set(['analysis', 'plan', 'testcases', 'inject']);

export const PRODUCT_GROUPS: ProductGroup[] = [
  {
    id: 'story',
    label: 'Story',
    icon: 'file',
    subs: [
      { id: 'overview', label: 'Overview' },
      { id: 'rewrite', label: 'Rewrite' },
      { id: 'mockups', label: 'Design' },
    ],
  },
  {
    id: 'discover',
    label: 'Discover',
    icon: 'search',
    subs: [
      { id: 'chat', label: 'Chat' },
      { id: 'analysis', label: 'Analysis' },
      { id: 'questions', label: 'Questions' },
      { id: 'notes', label: 'Notes' },
    ],
  },
  {
    id: 'deliver',
    label: 'Deliver',
    icon: 'send',
    subs: [
      { id: 'plan', label: 'Plan' },
      { id: 'testcases', label: 'Test cases' },
      { id: 'inject', label: 'Inject' },
    ],
  },
  {
    id: 'log',
    label: 'Log',
    icon: 'clock',
    subs: [{ id: 'history', label: 'History' }],
  },
];

export function visibleGroupsFor(treeKind: string | undefined): ProductGroup[] {
  if (treeKind !== 'doc') return PRODUCT_GROUPS;
  return PRODUCT_GROUPS
    .map((g) => ({ ...g, subs: g.subs.filter((s) => !TABS_HIDDEN_FOR_DOC.has(s.id)) }))
    .filter((g) => g.subs.length > 0);
}

export function sourceIcon(kind: string): IconName {
  switch (kind) {
    case 'jira': return 'ticket';
    case 'confluence': return 'globe';
    default: return 'file';
  }
}

/** Parse csv tags → deduplicated, trimmed, non-empty array. */
export function parseTags(csv: string | null | undefined): string[] {
  if (!csv) return [];
  return [...new Set(csv.split(',').map((t) => t.trim()).filter(Boolean))];
}

export function buildStoryTagsMap(stories: ProductStory[]): Map<string, string[]> {
  const m = new Map<string, string[]>();
  for (const s of stories) m.set(s.id, parseTags(s.tags));
  return m;
}

export function collectAllTags(tagsMap: Map<string, string[]>): string[] {
  const set = new Set<string>();
  for (const tags of tagsMap.values()) {
    for (const t of tags) set.add(t);
  }
  return [...set].sort();
}

const STORY_COLLATOR = getCollator();
const storyHaystackCache = new WeakMap<ProductStory, { tags: string[]; hay: string }>();

function storyHaystack(s: ProductStory, tags: string[]): string {
  const cached = storyHaystackCache.get(s);
  if (cached && cached.tags === tags) return cached.hay;
  const hay = `${s.title}\0${s.source_key ?? ''}\0${s.folder ?? ''}\0${tags.join('\0')}`.toLowerCase();
  storyHaystackCache.set(s, { tags, hay });
  return hay;
}

export function filterStories(
  stories: ProductStory[],
  tagsMap: Map<string, string[]>,
  query: string,
  tag: string | null,
): ProductStory[] {
  const q = query.trim().toLowerCase();
  if (!q && tag === null) return stories;
  return stories.filter((s) => {
    const tags = tagsMap.get(s.id) ?? [];
    if (tag !== null && !tags.includes(tag)) return false;
    if (!q) return true;
    return storyHaystack(s, tags).includes(q);
  });
}

export function flattenTreeOrder(tree: TreeNode[]): ProductStory[] {
  const out: ProductStory[] = [];
  for (const n of tree) {
    out.push(n.story);
    for (const f of n.folders) out.push(...f.children);
  }
  return out;
}

export function computeStageCounts(stories: ProductStory[]): [string, number][] {
  const m = new Map<string, number>();
  for (const s of stories) if (s.tree_kind !== 'doc') m.set(s.stage, (m.get(s.stage) ?? 0) + 1);
  return [...m.entries()].sort((a, b) => b[1] - a[1]);
}

export function computeRecentStories(stories: ProductStory[], limit = 8): ProductStory[] {
  return [...stories].sort((a, b) => STORY_COLLATOR.compare(b.updated_at ?? '', a.updated_at ?? '')).slice(0, limit);
}

export function buildStoryMenuItems(opts: {
  story: ProductStory;
  node?: TreeNode;
  onAddChild: () => void;
  onMoveToEpic: () => void;
  onSetFolder: () => void;
  onDetach: () => void;
  onMark: (kind: TreeKind) => void;
  onDelete: () => void;
}): MenuItem[] {
  const { story: s, node } = opts;
  const isEpicRow = !!node?.isEpic;
  const items: MenuItem[] = [];
  if (isEpicRow) {
    items.push({ label: 'Add child…', icon: 'plus', action: opts.onAddChild });
    items.push({ separator: true });
  }
  if (!isEpicRow || node?.childCount === 0) {
    items.push({ label: 'Move to epic…', icon: 'folder', action: opts.onMoveToEpic });
  }
  if (s.parent_id) {
    items.push({ label: 'Set folder…', icon: 'edit', action: opts.onSetFolder });
    items.push({ label: 'Detach from epic', icon: 'x', action: opts.onDetach });
  }
  if (!s.parent_id) {
    items.push(
      s.tree_kind === 'epic'
        ? { label: 'Unmark as epic', icon: 'folder', disabled: (node?.childCount ?? 0) > 0, action: () => opts.onMark('story') }
        : { label: 'Mark as epic', icon: 'folder', action: () => opts.onMark('epic') },
    );
  } else {
    items.push(
      s.tree_kind === 'doc'
        ? { label: 'Make a full story', icon: 'file', action: () => opts.onMark('story') }
        : { label: 'Make a doc', icon: 'note', action: () => opts.onMark('doc') },
    );
  }
  items.push({ separator: true });
  items.push({ label: 'Delete…', icon: 'trash', danger: true, action: opts.onDelete });
  return items;
}

export function buildMoveToEpicMenuItems(
  tree: TreeNode[],
  story: ProductStory,
  onMoveTo: (target: ProductStory) => void,
): MenuItem[] {
  const tops = tree.filter((n) => n.story.id !== story.id);
  const epics = tops.filter((n) => n.isEpic);
  const others = tops.filter((n) => !n.isEpic && !n.story.parent_id);
  const item = (n: TreeNode): MenuItem => ({
    label: `${n.story.title}${n.isEpic ? ` (epic · ${n.childCount})` : ''}`,
    icon: n.isEpic ? 'folder' : 'file',
    action: () => onMoveTo(n.story),
  });
  const items: MenuItem[] = [...epics.map(item)];
  if (epics.length && others.length) items.push({ separator: true, pinned: true });
  items.push(...others.map(item));
  if (!items.length) items.push({ label: 'No other top-level story to move under', disabled: true });
  return items;
}

/**
 * Capture the submenu target synchronously before `setTimeout(..., 0)` clears
 * `event.currentTarget`. Keyboard triggers and small button clicks return the
 * anchor `Element` (or `null` when unavailable so `ctxMenu.showAt` falls back
 * to the last live trigger / viewport centre instead of `(0, 0)`).
 */
export function captureSubMenuTarget(
  e: MouseEvent | KeyboardEvent,
): MouseEvent | Element | null {
  const el = e.currentTarget instanceof Element ? e.currentTarget : null;
  const keyboard = !('clientX' in e) || (e.type === 'click' && (e as MouseEvent).detail === 0);
  if (keyboard) return el;
  if (el && e.type === 'click' && el.getBoundingClientRect().height <= 48) return el;
  return e as MouseEvent;
}

