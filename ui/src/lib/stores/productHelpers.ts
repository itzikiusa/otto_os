// Pure helpers of the Product store: the epic tree, a story's own workspace,
// base64 for uploads, the autosave states and merging a read with edits made
// while it ran.
import { getCollator } from '../intlCache.ts';
import type { ProductStory } from '../api/types/product';

/** One epic's subtree in the derived {@link ProductStore.tree}: folders in
 *  first-seen order (the unfiled `''` folder first when present). */
export interface TreeNode {
  story: ProductStory;
  /** True when `tree_kind === 'epic'` OR the row has children (design §2.1). */
  isEpic: boolean;
  folders: { name: string; children: ProductStory[] }[];
  childCount: number;
}

/** Autosave state of one design artifact (design §4.1 status line). */
export type SaveState = 'saved' | 'dirty' | 'saving' | 'error' | 'conflict';

/** Autosave debounce for `PUT /product/attachments/{aid}/content` (§4.1). */
export const CONTENT_SAVE_DEBOUNCE_MS = 600;

/** Encode UTF-8 text / raw bytes as base64 for the content PUT. Chunked so a
 *  multi-MB payload doesn't blow the `String.fromCharCode` argument limit. */
export function toBase64(data: string | Uint8Array): string {
  const bytes = typeof data === 'string' ? new TextEncoder().encode(data) : data;
  let bin = '';
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    bin += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return btoa(bin);
}

/** Async base64 encoder backed by `FileReader.readAsDataURL` so multi-MB
 *  attachment uploads never block the main thread with a `String.fromCharCode`
 *  + `btoa` loop. Falls back to `toBase64` where `FileReader` is unavailable. */
export async function toBase64Async(data: string | Uint8Array): Promise<string> {
  if (typeof FileReader === 'undefined' || typeof Blob === 'undefined') return toBase64(data);
  const blob =
    typeof data === 'string'
      ? new Blob([data], { type: 'application/octet-stream' })
      : new Blob([data as Uint8Array<ArrayBuffer>], { type: 'application/octet-stream' });
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = typeof reader.result === 'string' ? reader.result : '';
      const comma = res.indexOf(',');
      resolve(comma >= 0 ? res.slice(comma + 1) : res);
    };
    reader.onerror = () => reject(reader.error ?? new Error('Couldn’t encode attachment'));
    reader.readAsDataURL(blob);
  });
}

/** The workspace a story's agent routes live under (api-contracts-4-01): the
 *  story's own creating `workspace_id`, NOT the current workspace. The list is
 *  a global library, but `analyze` / `rewrite` / `testcases/generate` /
 *  `plan/generate` / `plan` / `inject-session` 404 "story not found in
 *  workspace" for any other `{ws}`. Falls back to `fallback` (the current
 *  workspace) only when the story is not loaded. Pure — unit-tested. */
export function storyWorkspaceId(
  id: string,
  stories: readonly Pick<ProductStory, 'id' | 'workspace_id'>[],
  detail: Pick<ProductStory, 'id' | 'workspace_id'> | null | undefined,
  fallback: string,
): string {
  if (detail && detail.id === id && detail.workspace_id) return detail.workspace_id;
  return stories.find((s) => s.id === id)?.workspace_id || fallback;
}

/** Group a FLAT story list into the epic tree (design §3.2): children by
 *  `parent_id` → `folder`. Top-level rows keep list order; a child whose parent
 *  is missing from `stories` (tag-filtered out / not loaded) is shown at top
 *  level rather than vanishing. Pure, so the page can run it over a filtered list. */
const PRODUCT_FOLDER_COLLATOR = getCollator(undefined, { sensitivity: 'base' });

export function buildTree(stories: ProductStory[]): TreeNode[] {
  const byParent = new Map<string, ProductStory[]>();
  const ids = new Set(stories.map((s) => s.id));
  for (const s of stories) {
    if (s.parent_id && ids.has(s.parent_id)) {
      const list = byParent.get(s.parent_id) ?? [];
      list.push(s);
      byParent.set(s.parent_id, list);
    }
  }
  const nodes: TreeNode[] = [];
  for (const s of stories) {
    if (s.parent_id && ids.has(s.parent_id)) continue;
    const kids = byParent.get(s.id) ?? [];
    const folderMap = new Map<string, TreeNode['folders'][number]>();
    for (const k of kids) {
      const name = k.folder ?? '';
      let f = folderMap.get(name);
      if (!f) { f = { name, children: [] }; folderMap.set(name, f); }
      f.children.push(k);
    }
    const folders = [...folderMap.values()].sort((a, b) =>
      a.name === '' ? -1 : b.name === '' ? 1 : PRODUCT_FOLDER_COLLATOR.compare(a.name, b.name));
    nodes.push({ story: s, isEpic: s.tree_kind === 'epic' || kids.length > 0, folders, childCount: kids.length });
  }
  return nodes;
}

// Raw collections use immutable updates. Keep rows changed while a GET was
// pending, but take unchanged and previously unseen rows from that response.
export function mergeRead<T extends { id: string }>(before: T[], live: T[], rows: T[], newestFirst = false): T[] {
  if (before === live) return rows;
  const previous = new Map(before.map((row) => [row.id, row]));
  const changes = new Map(live.filter((row) => previous.get(row.id) !== row).map((row) => [row.id, row]));
  const retained = new Set(live.map((row) => row.id));
  const merged = rows.filter((row) => !previous.has(row.id) || retained.has(row.id)).map((row) => {
    const change = changes.get(row.id);
    changes.delete(row.id);
    return change ?? row;
  });
  return newestFirst ? [...changes.values(), ...merged] : [...merged, ...changes.values()];
}
