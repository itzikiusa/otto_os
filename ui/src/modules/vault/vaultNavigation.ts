// Pure navigation history, recent notes, tab-batch, view-mode, scroll-ratio,
// search-match extraction, and tree-ancestor helpers for Vault.
// Kept rune-free so `node --test` tests every rule directly.
import type { VaultDirEntry, VaultStatus, VaultSwitchHit } from '../../lib/api/types';

export type VaultNoteViewMode = 'read' | 'edit' | 'split';

export interface VaultTabLike {
  kind: 'note' | 'file';
  path: string;
}

export const NAV_HISTORY_MAX = 50;
export const RECENT_PATHS_MAX = 30;

/** Removing notes can join two visits to the same note, including the open one. */
export function pruneNavStack(
  stack: readonly string[], removed: (path: string) => boolean, currentPath: string | null,
): string[] {
  const kept: string[] = [];
  for (const path of stack) {
    if (!removed(path) && kept.at(-1) !== path) kept.push(path);
  }
  if (kept.at(-1) === currentPath) kept.pop();
  return kept;
}

/** Push a navigation transition (`fromPath` → `toPath`) onto back/forward stacks. */
export function pushNavHistory(
  backStack: readonly string[],
  fromPath: string | null,
  toPath: string,
  maxSize = NAV_HISTORY_MAX,
): { backStack: string[]; forwardStack: string[] } {
  if (!fromPath || fromPath === toPath) {
    return { backStack: [...backStack], forwardStack: [] };
  }
  const next = backStack[backStack.length - 1] === fromPath ? [...backStack] : [...backStack, fromPath];
  if (next.length > maxSize) next.splice(0, next.length - maxSize);
  return { backStack: next, forwardStack: [] };
}

/** Step backward in navigation history. */
export function stepNavBack(
  backStack: readonly string[],
  forwardStack: readonly string[],
  currentPath: string | null,
  maxSize = NAV_HISTORY_MAX,
): { target: string; backStack: string[]; forwardStack: string[] } | null {
  if (backStack.length === 0) return null;
  const nextBack = [...backStack];
  const target = nextBack.pop()!;
  const nextFwd = currentPath && currentPath !== target
    ? [...forwardStack, currentPath].slice(-maxSize)
    : [...forwardStack];
  return { target, backStack: nextBack, forwardStack: nextFwd };
}

/** Step forward in navigation history. */
export function stepNavForward(
  backStack: readonly string[],
  forwardStack: readonly string[],
  currentPath: string | null,
  maxSize = NAV_HISTORY_MAX,
): { target: string; backStack: string[]; forwardStack: string[] } | null {
  if (forwardStack.length === 0) return null;
  const nextFwd = [...forwardStack];
  const target = nextFwd.pop()!;
  const nextBack = currentPath && currentPath !== target
    ? [...backStack, currentPath].slice(-maxSize)
    : [...backStack];
  return { target, backStack: nextBack, forwardStack: nextFwd };
}

/** Jump directly to index `idx` in a navigation history stack (`back` or `forward`). */
export function jumpNavStack(
  sourceStack: readonly string[],
  otherStack: readonly string[],
  currentPath: string | null,
  idx: number,
  maxSize = NAV_HISTORY_MAX,
): { target: string; sourceStack: string[]; otherStack: string[] } | null {
  if (idx < 0 || idx >= sourceStack.length) return null;
  const target = sourceStack[idx];
  const skipped = sourceStack.slice(idx + 1).reverse();
  const cur = currentPath && currentPath !== target ? [currentPath] : [];
  return {
    target,
    sourceStack: sourceStack.slice(0, idx),
    otherStack: [...otherStack, ...cur, ...skipped].slice(-maxSize),
  };
}

/** Record an opened note path at the front of the recent-notes list (deduped, bounded). */
export function recordRecentPath(
  recentPaths: readonly string[],
  path: string,
  maxSize = RECENT_PATHS_MAX,
): string[] {
  if (!path) return [...recentPaths];
  return [path, ...recentPaths.filter((p) => p !== path)].slice(0, maxSize);
}

/** On an empty Quick Switcher query, surface recently opened notes first. */
export function orderSwitcherWithRecents(
  hits: readonly VaultSwitchHit[],
  recentPaths: readonly string[],
  query: string,
): VaultSwitchHit[] {
  if (query.trim().length > 0 || recentPaths.length === 0) return [...hits];
  const byPath = new Map<string, VaultSwitchHit>();
  for (const h of hits) {
    if (!byPath.has(h.path)) byPath.set(h.path, h);
  }
  const seen = new Set<string>();
  const out: VaultSwitchHit[] = [];
  for (const p of recentPaths) {
    if (!p || seen.has(p)) continue;
    seen.add(p);
    const existing = byPath.get(p);
    if (existing) {
      out.push(existing);
    } else {
      const base = (p.split('/').pop() ?? p).replace(/\.md$/i, '');
      out.push({ path: p, title: base, alias: null, score: 0 });
    }
  }
  for (const h of hits) {
    if (!seen.has(h.path)) {
      seen.add(h.path);
      out.push(h);
    }
  }
  return out;
}

/** Parse persisted vault note view mode (backwards-compatible with legacy `'edit'` / `'read'`). */
export function parseVaultViewMode(raw: string | null | undefined): VaultNoteViewMode {
  if (raw === 'edit' || raw === 'split') return raw;
  return 'read';
}

/** Partition tabs for "Close others" around index `keepIndex`. */
export function closeOtherVaultTabs<T extends VaultTabLike>(
  tabs: readonly T[],
  keepIndex: number,
): { tabs: T[]; activeTab: number } {
  const keep = tabs[keepIndex];
  if (!keep) return { tabs: [...tabs], activeTab: -1 };
  return { tabs: [keep], activeTab: 0 };
}

/** Partition tabs for "Close to the right" of index `anchorIndex`. */
export function closeRightVaultTabs<T extends VaultTabLike>(
  tabs: readonly T[],
  anchorIndex: number,
  activeTab: number,
): { tabs: T[]; activeTab: number; closedActive: boolean } {
  if (anchorIndex < 0 || anchorIndex >= tabs.length - 1) {
    return { tabs: [...tabs], activeTab, closedActive: false };
  }
  const kept = tabs.slice(0, anchorIndex + 1);
  const closedActive = activeTab > anchorIndex;
  return { tabs: kept, activeTab: closedActive ? anchorIndex : activeTab, closedActive };
}

/** Ancestor folder paths for `'a/b/c.md'` → `['a', 'a/b']`. */
export function ancestorFoldersOf(path: string): string[] {
  const clean = path.replace(/^\/+|\/+$/g, '');
  const parts = clean.split('/').filter(Boolean);
  const out: string[] = [];
  for (let i = 0; i < parts.length - 1; i++) {
    out.push(parts.slice(0, i + 1).join('/'));
  }
  return out;
}

/** Extract the matched text from an FTS5 `‹…›` snippet (falling back to the first
 *  plain search term in `query`) so NoteView can scroll to & highlight the match. */
export function extractSearchMatchText(snippet: string | null | undefined, query: string): string {
  if (snippet) {
    const m = /‹([^‹›]+)›/.exec(snippet);
    if (m && m[1].trim()) return m[1].trim();
  }
  const plain = query
    .split(/\s+/)
    .map((tok) => tok.trim())
    .filter((tok) => tok && !/^[a-z-]+:/i.test(tok))
    .map((tok) => tok.replace(/^["']|["']$/g, ''))
    .filter(Boolean);
  return plain[0] ?? '';
}

/** Relative scroll position in `[0, 1]` for preserving scroll across Edit ↔ Read toggles. */
export function computeScrollRatio(scrollTop: number, scrollHeight: number, clientHeight = 0): number {
  const span = Math.max(1, scrollHeight - clientHeight);
  return Math.max(0, Math.min(1, scrollTop / span));
}

/** Convert a `[0, 1]` scroll ratio back into a pixel `scrollTop` for the destination pane. */
export function targetScrollTop(ratio: number, scrollHeight: number, clientHeight = 0): number {
  const clamped = Math.max(0, Math.min(1, ratio));
  const span = Math.max(0, scrollHeight - clientHeight);
  return Math.round(clamped * span);
}

/** 1-based line number of the first case-insensitive match of `term` in `raw` (for Edit mode). */
export function findMatchLine(raw: string, term: string): number | null {
  const needle = term.trim().toLowerCase();
  if (!needle) return null;
  const idx = raw.toLowerCase().indexOf(needle);
  if (idx < 0) return null;
  let line = 1;
  for (let i = 0; i < idx; i++) if (raw.charCodeAt(i) === 10) line++;
  return line;
}

/** Prefill payloads for Vault docs-agent / refine actions (extracted to keep vault.svelte.ts compact). */
export function buildReviewFixBundlePrefill(dir: string) {
  return {
    prompt:
      `REVIEW AND FIX the existing documentation bundle \`${dir}/\` in this vault — ` +
      `repair in place, do NOT rewrite it from scratch.\n\n` +
      `1. Read the bundle’s index.md, coverage.md and overview.md; locate the source ` +
      `repository from overview.md’s frontmatter (repo:/commit:).\n` +
      `2. Verify the docs against the CURRENT code: every claim, citation (file:line), ` +
      `example, link, table, diagram and OpenAPI operation.\n` +
      `3. FIX in place: wrong or stale claims; placeholder/meta examples (replace with ` +
      `REAL bodies from the code — actual field names, plausible values); missing ` +
      `flow-note sections (trigger, numbered steps naming each store as engine + ` +
      `table/collection, request/response examples, failure/retry, one diagram); broken ` +
      `mermaid/d2 fences; dangling links (forward links into not-yet-scanned dependency ` +
      `bundles are FINE — leave those); coverage rows that no longer match reality.\n` +
      `4. Run the OKF validator and the staged audit script; resolve every finding.\n\n` +
      `Finish with a one-line summary of what was fixed.`,
    skills: ['vault-repo-docs'],
  };
}

export function buildDirAgentPrefill(dir: string, instruction: string) {
  const inst = instruction.trim()
    ? `Instruction:\n${instruction.trim()}`
    : `Instruction:\n(write what to do with this folder here, then press Run)`;
  return {
    prompt:
      `Work on the folder \`${dir}/\` of this vault. Read its index and notes first; ` +
      `keep every note’s content source-backed (never drop citations, examples or ` +
      `diagrams while reorganizing), and keep all links — inbound and outbound — ` +
      `resolving when you move or rename notes (update index.md files accordingly).\n\n` +
      `${inst}\n\n` +
      `Finish with a one-line summary of what changed.`,
    skills: [] as string[],
  };
}

export function buildGroupAgentPrefill(
  paths: string[],
  instruction: string | null,
  agent?: { provider: string; model?: string },
) {
  const list = paths.map((p) => `- \`${p}\``).join('\n');
  const task = instruction
    ? `Instruction:\n${instruction}`
    : `REVIEW AND FIX each of these notes in place, treating them as ONE coherent set: ` +
      `verify every claim, citation (file:line), example and link against the CURRENT ` +
      `source code; replace placeholder/meta examples with REAL bodies from the code; ` +
      `fill missing required sections; fix broken mermaid/d2 fences; align terminology ` +
      `and cross-links BETWEEN these notes.`;
  return {
    prompt:
      `Work on this specific GROUP of notes in the vault — these and ONLY these:\n` +
      `${list}\n\n${task}\n\n` +
      `Finish with a one-line summary per note changed.`,
    skills: ['vault-repo-docs'],
    autorun: true,
    agents: agent ? [agent] : undefined,
  };
}

export interface PropertyDraft {
  base: string;
  initialValues: Record<string, string>;
  values: Record<string, string>;
}
const parkedPropertyDrafts = new Map<string, PropertyDraft>();
const propKey = (vaultId: number, path: string): string => `${vaultId}:${path}`;

export function getPropertyDraft(vaultId: number, path: string): PropertyDraft | null {
  return parkedPropertyDrafts.get(propKey(vaultId, path)) ?? null;
}

export function setPropertyDraft(vaultId: number, path: string, draft: PropertyDraft): void {
  parkedPropertyDrafts.set(propKey(vaultId, path), {
    base: draft.base,
    initialValues: { ...draft.initialValues },
    values: { ...draft.values },
  });
}

export function clearPropertyDraft(vaultId: number, path: string): void {
  parkedPropertyDrafts.delete(propKey(vaultId, path));
}

export function hasDirtyPropertyDraft(vaultId: number, path: string): boolean {
  const d = parkedPropertyDrafts.get(propKey(vaultId, path));
  if (!d) return false;
  for (const k of Object.keys(d.values)) {
    if ((d.values[k] ?? '') !== (d.initialValues[k] ?? '')) return true;
  }
  return false;
}

export function quoteSearchPathToken(dir: string): string {
  const p = dir.replace(/\/+$/, '');
  if (!p) return '';
  return /\s/.test(p) ? `path:"${p}/"` : `path:${p}/`;
}

/** Wrap free-text terms in quotes while keeping structured predicates outside. */
export function wrapExactPhraseQuery(query: string): { next: string; cursorOffset?: number } {
  const trimmed = query.trim();
  if (!trimmed) return { next: '""', cursorOffset: 1 };
  // Tokenize keeping quoted tokens together.
  const tokens = trimmed.match(/(?:[^\s"]+|"[^"]*")+/g) ?? [];
  const predicates: string[] = [];
  const free: string[] = [];
  for (const tok of tokens) {
    if (/^(?:tag|path|type|status|stale|orphan|links-to|links_to):/i.test(tok)) predicates.push(tok);
    else free.push(tok);
  }
  if (free.length === 0) {
    const next = [...predicates, '""'].join(' ');
    return { next, cursorOffset: next.length - 1 };
  }
  const joined = free.join(' ');
  if (joined.startsWith('"') && joined.endsWith('"') && free.length === 1) {
    const next = `${trimmed} ""`;
    return { next, cursorOffset: next.length - 1 };
  }
  const stripped = free.map((t) => t.replace(/^"+|"+$/g, '')).filter(Boolean).join(' ');
  if (!stripped) {
    const next = [...predicates, '""'].join(' ');
    return { next, cursorOffset: next.length - 1 };
  }
  return { next: [...predicates, `"${stripped}"`].join(' ') };
}

export function linkSignature(raw: string): string {
  const out: string[] = [];
  for (const m of raw.matchAll(/\[\[([^\]\n]+)\]\]|\]\(([^)\s]+)/g)) out.push(m[1] ?? m[2] ?? '');
  return out.join('\n');
}

export function sameVaultStatus(a: VaultStatus | null, b: VaultStatus): boolean {
  return !!a && a.id === b.id && (a.generation ?? null) === (b.generation ?? null) &&
    (a.graph_generation ?? null) === (b.graph_generation ?? null) &&
    a.scan_state === b.scan_state && a.last_scan_at === b.last_scan_at && a.notes === b.notes &&
    a.links === b.links && a.unresolved === b.unresolved && a.tags === b.tags &&
    a.attachments === b.attachments && JSON.stringify(a.search_index ?? null) === JSON.stringify(b.search_index ?? null);
}

export interface TreeNodeLike {
  entry: VaultDirEntry;
  depth: number;
  open: boolean;
  loaded: boolean;
  loading: boolean;
  children: TreeNodeLike[];
}

export function mergeTreeLevel<T extends TreeNodeLike>(prev: T[], entries: VaultDirEntry[], depth: number): T[] {
  const old = new Map(prev.map((n) => [n.entry.path, n]));
  return entries.map((e) => {
    const ex = old.get(e.path);
    if (ex) { ex.entry = e; ex.depth = depth; return ex; }
    return { entry: e, depth, open: false, loaded: false, loading: false, children: [] } as unknown as T;
  });
}

export function remapVaultRename(
  from: string,
  to: string,
  state: {
    tabs: VaultTabLike[];
    notePath: string | null;
    filePath: string | null;
    backStack: readonly string[];
    forwardStack: readonly string[];
    recentPaths: readonly string[];
  },
) {
  const remap = (p: string | null): string | null =>
    p === from ? to : p?.startsWith(`${from}/`) ? to + p.slice(from.length) : null;
  const remapList = (list: readonly string[]): string[] => list.map((p) => remap(p) ?? p);
  const nextNote = remap(state.notePath);
  let backStack = remapList(state.backStack).filter((p, i, a) => p !== a[i - 1]);
  if (nextNote && backStack.at(-1) === nextNote) backStack = backStack.slice(0, -1);
  return {
    tabs: state.tabs.map((t) => { const next = remap(t.path); return next ? { ...t, path: next } : t; }),
    nextNote,
    nextFile: remap(state.filePath),
    backStack,
    forwardStack: remapList(state.forwardStack).filter((p, i, a) => p !== a[i - 1]),
    recentPaths: [...new Set(remapList(state.recentPaths))],
  };
}

export function buildReviewFixNotePrompt(): string {
  return (
    `Review this note against the source repository it documents, then FIX it in place: ` +
    `verify every claim, citation (file:line), example and link against the CURRENT code ` +
    `and correct anything wrong or stale; replace placeholder/meta examples with REAL ` +
    `bodies lifted from the code (actual field names, plausible values); fill missing ` +
    `required sections (flow notes: trigger, numbered steps naming each store as engine + ` +
    `table/collection, request/response examples, failure/retry, one diagram); verify ` +
    `every mermaid/d2 fence parses and fix or simplify broken ones; keep it dense. ` +
    `Reply with a one-line summary of what you fixed.`
  );
}
