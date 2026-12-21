// Split-pane axis observation, pointer resize, and editor-handle wrapping
// extracted from `IdeEditorArea.svelte` to keep it well under 800 lines.

import { startMouseDrag } from '../../../lib/dragCursor';
import { lsGet } from '../../../lib/storage';
import type * as CmIdeMod from '../../../lib/components/cm-ide-extensions';
import type { IdeEditorHandle, IdeSymbolNode } from '../ideStore.svelte';
import type { IdeOutlineNode } from './ideLangAnalyzer';

export type ExtendedEditorRef = IdeEditorHandle & {
  insertText?: (text: string) => void;
  evictPaths?: (paths: Iterable<string> | 'all') => void;
  notifyDidSave?: () => void;
  reconnectLspClients?: (rootPath?: string) => void;
  disposeLspClients?: (rootPath?: string) => void;
  replaceBufferContent?: (nextContent: string, range?: { from: number; to: number }) => boolean;
  applyQuickFixEdits?: (edits: CmIdeMod.IdeConcreteTextEdit[]) => boolean;
  applyClientDiagFix?: (fix: CmIdeMod.ClientDiagQuickFix) => boolean;
  getAvailableQuickFixes?: (line?: number, symbol?: string) => {
    clientFixes: CmIdeMod.ClientDiagQuickFix[];
    deterministicFixes: CmIdeMod.IdeQuickFixAction[];
    docText: string;
  };
};

export function readSavedSplitRatio(key: string): number {
  const v = Number(lsGet(key) ?? '');
  return Number.isFinite(v) && v >= 0.2 && v <= 0.8 ? v : 0.5;
}

export function filterItemsByPath<T extends { path: string }>(
  items: readonly T[],
  p: string | undefined,
  empty: T[],
): T[] {
  if (!p || items.length === 0) return empty;
  const hit = items.filter((x) => x.path === p);
  return hit.length ? hit : empty;
}

export function findAdjacentSymbolTarget(
  syms: readonly IdeSymbolNode[],
  currentLine: number,
  delta: -1 | 1,
): { line: number; col: number } | null {
  const flat: IdeSymbolNode[] = [];
  const walk = (nodes: readonly IdeSymbolNode[]) => {
    for (const n of nodes) {
      flat.push(n);
      if (n.children?.length) walk(n.children);
    }
  };
  walk(syms);
  if (!flat.length) return null;
  flat.sort((a, b) => a.line - b.line);
  const target =
    delta > 0
      ? (flat.find((s) => s.line > currentLine) ?? flat[0])
      : ([...flat].reverse().find((s) => s.line < currentLine) ?? flat[flat.length - 1]);
  return target ? { line: target.line, col: (target as IdeOutlineNode).column || 1 } : null;
}

export function createFocusRetryController(selector: string, maxTries = 12): {
  focus(): void;
  cancel(): void;
} {
  let raf = 0;
  return {
    focus() {
      if (raf) cancelAnimationFrame(raf);
      let tries = 0;
      const step = (): void => {
        raf = 0;
        const el = document.querySelector<HTMLElement>(selector);
        if (el) el.focus();
        else if (++tries < maxTries) raf = requestAnimationFrame(step);
      };
      raf = requestAnimationFrame(step);
    },
    cancel() {
      if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
    },
  };
}

export function toIdeEditorHandle(ref: ExtendedEditorRef): IdeEditorHandle {
  const h: IdeEditorHandle & { applyQuickFixEdits?: (edits: CmIdeMod.IdeConcreteTextEdit[]) => boolean } = {
    applyPrefixSuffix: (prefix, suffix) => ref.applyPrefixSuffix(prefix, suffix),
    splitSelectionToLines: () => ref.splitSelectionToLines(),
    goToLine: (line, col) => ref.goToLine(line, col),
    focus: () => ref.focus(),
    getSelectionRange: () => ref.getSelectionRange?.() ?? null,
    replaceBufferContent: (nextContent, range) => ref.replaceBufferContent?.(nextContent, range) ?? false,
    applyAgentEdit: (nextContent, range) => ref.applyAgentEdit?.(nextContent, range) ?? false,
    applyQuickFixEdits: (edits) => ref.applyQuickFixEdits?.(edits) ?? false,
    lspRenameEdits: (line, column, newName) => ref.lspRenameEdits?.(line, column, newName) ?? Promise.resolve(null),
    lspReferences: (line, column) => ref.lspReferences?.(line, column) ?? Promise.resolve(null),
    lspQuickFixes: (line) => ref.lspQuickFixes?.(line) ?? Promise.resolve(null),
    lspSwitchSourceHeader: () => ref.lspSwitchSourceHeader?.() ?? Promise.resolve(null),
  };
  return h;
}

export function isSplitVertical(panesEl: HTMLElement | null, splitDirection: 'right' | 'down' | null, stack: boolean): boolean {
  if (splitDirection === 'down' || stack) return true;
  if (typeof window !== 'undefined' && window.innerWidth <= 640) return true;
  return Boolean(panesEl && getComputedStyle(panesEl).flexDirection === 'column');
}

export function startSplitPaneDrag(
  e: MouseEvent,
  panesEl: HTMLElement,
  down: boolean,
  onRatio: (next: number) => void,
  onCommit: () => void,
): () => void {
  const rect = panesEl.getBoundingClientRect();
  const rtl = getComputedStyle(panesEl).direction === 'rtl';
  return startMouseDrag(e, {
    cursor: down ? 'row-resize' : 'col-resize',
    onMove: (me) => {
      const raw = down
        ? (me.clientY - rect.top) / Math.max(1, rect.height)
        : (rtl ? rect.right - me.clientX : me.clientX - rect.left) / Math.max(1, rect.width);
      onRatio(Math.max(0.2, Math.min(0.8, raw)));
    },
    onEnd: onCommit,
  });
}
