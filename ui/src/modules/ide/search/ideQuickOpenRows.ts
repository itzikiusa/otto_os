import { ide, ideBasename, type IdeSearchItem } from '../ideStore.svelte';
import type { IdeAction } from '../shell/ideActions';
import { dropTextHitsShownAsSymbols, recentFileRows, type QuickOpenTab, type parseQuickOpenQuery, type compileFileMask } from './ideQuickOpenModel';

export type NavRow =
  | { kind: 'action'; action: IdeAction }
  | { kind: 'hit'; item: IdeSearchItem; groupStart: boolean }
  | { kind: 'recent'; path: string; groupStart: string | null }
  | { kind: 'line'; line: number | null; col: number | null };

export function quickOpenRows(
  tab: QuickOpenTab,
  query: string,
  parsed: ReturnType<typeof parseQuickOpenQuery>,
  focusedFilePath: string | null,
  filteredActions: IdeAction[],
  compiledFileMask: ReturnType<typeof compileFileMask> | null,
): NavRow[] {
  const out: NavRow[] = [];
  if (tab === 'actions') {
    for (const action of filteredActions) out.push({ kind: 'action', action });
    return out;
  }
  if (parsed.lineOnly) {
    if (focusedFilePath) out.push({ kind: 'line', line: parsed.line, col: parsed.col });
    return out;
  }
  if ((tab === 'all' || tab === 'files') && !query.trim()) {
    let prev: string | null = null;
    for (const r of recentFileRows(ide.recentPaths, ide.tabs.map((t) => t.path), ide.activePath)) {
      out.push({ kind: 'recent', path: r.path, groupStart: r.source !== prev ? r.source : null });
      prev = r.source;
    }
    return out;
  }
  const hits = tab === 'all' ? dropTextHitsShownAsSymbols(ide.searchResults) : ide.searchResults;
  const mask = compiledFileMask;
  let prevPath = '';
  for (const item of hits) {
    if (mask && !mask(ideBasename(item.path), ide.relativePath(ide.resolvePath(item.path)))) continue;
    const groupStart = tab === 'text' && item.path !== prevPath;
    prevPath = item.path;
    out.push({ kind: 'hit', item, groupStart });
  }
  for (const action of filteredActions) out.push({ kind: 'action', action });
  return out;
}

export function rowKey(row: NavRow, idx: number): string {
  if (row.kind === 'action') return `act:${row.action.id}`;
  if (row.kind === 'recent') return `rec:${row.path}`;
  if (row.kind === 'line') return 'line';
  return `hit:${row.item.kind}:${row.item.path}:${row.item.line ?? 0}:${idx}`;
}
