// Shared CodeMirror 6 plumbing for `CodeEditor.svelte`:
// 24-tab `keptStates` cache, whole-document ⌘F provider, read-only/multi-cursor
// extensions, durable state restoration, and smart-indent / cursor-position re-exports.

import {
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  closeCompletion,
  completionStatus,
  selectedCompletion,
  startCompletion,
  type CompletionSource,
} from '@codemirror/autocomplete';
import { history, historyField, historyKeymap, insertNewlineAndIndent } from '@codemirror/commands';
import { foldedRanges, foldGutter, unfoldEffect } from '@codemirror/language';
import {
  EditorSelection,
  EditorState,
  Prec,
  StateEffect,
  StateField,
  type ChangeSpec,
  type Extension,
  type SelectionRange,
  type Text,
} from '@codemirror/state';
import { crosshairCursor, Decoration, EditorView, gutter, keymap, rectangularSelection, type DecorationSet } from '@codemirror/view';
import {
  forgetEditorState,
  loadEditorState,
  PERSIST_MAX_BYTES,
  prepareEditorHistory,
  saveEditorState,
} from '../editor-history.ts';
import type { FindProvider } from '../findProviders';
import type { SqlDialectName } from '../sql-dialects';
import type * as CmIdeHistType from './cm-ide-history';
import { langGutters, langKeyFor } from './langForPath.ts';
import { isMakefilePath } from './makefilePath.ts';

export function extOf(p: string): string {
  if (p.startsWith('jdt://')) return 'java';
  const clean = p.split('?')[0];
  const base = clean.slice(clean.lastIndexOf('/') + 1);
  const dot = base.lastIndexOf('.');
  return dot < 0 ? '' : base.slice(dot + 1).toLowerCase();
}

export { isMakefilePath, langGutters };

/** The editor language key (langForPath.ts: file names, extensions, then the hint). */
export const langExtOf = (filePath: string, hint?: string): string => langKeyFor(filePath, hint);

export function clampSelectionToDoc(docLen: number, anchor: number, head: number): { anchor: number; head: number } {
  const max = Math.max(0, docLen);
  const safeAnchor = Number.isFinite(anchor) ? Math.max(0, Math.min(max, Math.trunc(anchor))) : 0;
  const safeHead = Number.isFinite(head) ? Math.max(0, Math.min(max, Math.trunc(head))) : safeAnchor;
  return { anchor: safeAnchor, head: safeHead };
}

export function computeMinimalTextUpdate(
  oldText: string,
  newText: string,
  anchor: number,
  head: number,
): { from: number; to: number; insert: string; anchor: number; head: number } | null {
  const normOld = oldText.indexOf('\r') >= 0 ? oldText.replace(/\r\n?/g, '\n') : oldText;
  const normNew = newText.indexOf('\r') >= 0 ? newText.replace(/\r\n?/g, '\n') : newText;
  if (normOld === normNew) return null;
  const minLen = Math.min(normOld.length, normNew.length);
  let prefix = 0;
  while (prefix < minLen && normOld.charCodeAt(prefix) === normNew.charCodeAt(prefix)) prefix++;
  let suffix = 0;
  const maxSuffix = minLen - prefix;
  while (
    suffix < maxSuffix &&
    normOld.charCodeAt(normOld.length - 1 - suffix) === normNew.charCodeAt(normNew.length - 1 - suffix)
  ) {
    suffix++;
  }
  const from = prefix;
  const to = normOld.length - suffix;
  const insert = normNew.slice(prefix, normNew.length - suffix);
  const delta = insert.length - (to - from);

  const mapPos = (p: number): number => {
    const clamped = Math.max(0, Math.min(normOld.length, Number.isFinite(p) ? Math.trunc(p) : 0));
    if (clamped <= from) return clamped;
    if (clamped >= to) return Math.max(0, Math.min(normNew.length, clamped + delta));
    return Math.max(0, Math.min(normNew.length, from + Math.min(insert.length, clamped - from)));
  };

  const mapped = clampSelectionToDoc(normNew.length, mapPos(anchor), mapPos(head));
  return { from, to, insert, anchor: mapped.anchor, head: mapped.head };
}

export interface CursorChangeInfo {
  line: number;
  column: number;
  cursorCount: number;
  selectedLines: number;
  selectedChars: number;
  selectionLength: number;
  selections: { anchor: number; head: number }[];
}

export { tokenTheme } from './cm-token-theme.ts';
export const lightEditorTheme = EditorView.theme(
  {
    '&': { color: 'var(--text)', backgroundColor: 'transparent' },
    '.cm-content': { caretColor: 'var(--text)' },
    '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text)' },
    '.cm-selectionBackground, &.cm-focused .cm-selectionBackground': { backgroundColor: 'var(--accent-line)' },
    '.cm-activeLine': { backgroundColor: 'color-mix(in srgb, var(--text-dim) 8%, transparent)' },
    '.cm-gutters': { backgroundColor: 'transparent', color: 'var(--text-dim)', border: 'none' },
    '.cm-activeLineGutter': { backgroundColor: 'transparent' },
  },
  { dark: false },
);

export const placeholderEditorTheme = EditorView.theme({
  '.cm-placeholder': { color: 'var(--text-dim)', fontStyle: 'normal' },
  // Row flex already stretches each gutter to the full content height. CodeMirror's extra
  // `min-height: 100%` of that ~80k px box made WebKit re-lay out every gutter column on ANY
  // layout of the page (a typed character, the status bar's "Ln, Col"): 17 -> 4 ms per layout.
  '.cm-gutter': { minHeight: '0' },
  // The gutter itself is CodeMirror's flex COLUMN of line elements: only its width is set
  // here. Centring belongs to each line element — centring the column floats a short file's
  // fold chevron into the middle of the empty gutter.
  '.cm-foldGutter': { inlineSize: '14px', minInlineSize: '14px', maxInlineSize: '14px', padding: '0', boxSizing: 'border-box' },
  '.cm-foldGutter .cm-gutterElement': {
    inlineSize: '14px',
    minInlineSize: '14px',
    maxInlineSize: '14px',
    padding: '0',
    display: 'flex',
    alignItems: 'center',
    justifyContent: 'center',
    boxSizing: 'border-box',
  },
});

export function createIdeColdGutterPlaceholders(): { bp: Extension; diff: Extension; deps: Extension } {
  return {
    bp: [
      Prec.high(gutter({ class: 'cm-ide-bp-gutter' })),
      EditorView.baseTheme({
        '.cm-ide-bp-gutter, .cm-ide-bp-gutter .cm-gutterElement': {
          inlineSize: '34px',
          minInlineSize: '34px',
          maxInlineSize: '34px',
          paddingInline: '2px 1px',
          boxSizing: 'border-box',
        },
      }),
    ],
    diff: [
      gutter({ class: 'cm-ide-diff-gutter' }),
      EditorView.baseTheme({
        '.cm-ide-diff-gutter, .cm-ide-diff-gutter .cm-gutterElement': {
          inlineSize: '7px',
          minInlineSize: '7px',
          maxInlineSize: '7px',
          padding: '0',
          boxSizing: 'border-box',
        },
      }),
    ],
    deps: [
      Prec.high(gutter({ class: 'cm-ide-dep-gutter' })),
      EditorView.baseTheme({
        '.cm-ide-dep-gutter, .cm-ide-dep-gutter .cm-gutterElement': {
          inlineSize: '18px',
          minInlineSize: '18px',
          maxInlineSize: '18px',
          padding: '0',
          boxSizing: 'border-box',
        },
      }),
    ],
  };
}

export function hasLongLine(doc: Text, limit: number): boolean {
  if (doc.length <= limit) return false;
  let run = 0;
  for (const it = doc.iter(); !it.next().done; ) {
    if (it.lineBreak) run = 0;
    else if ((run += it.value.length) > limit) return true;
  }
  return false;
}

export function createPlainLineWatch(opts: {
  getLimit: () => number;
  isPlain: () => boolean;
  setPlain: (target: EditorView, on: boolean) => void;
}): { extension: Extension; cancel: () => void } {
  let plainRecheck: ReturnType<typeof setTimeout> | null = null;
  const cancel = () => {
    if (plainRecheck) clearTimeout(plainRecheck);
    plainRecheck = null;
  };
  const extension = EditorView.updateListener.of((u) => {
    const limit = opts.getLimit();
    if (!u.docChanged || limit <= 0) return;
    if (opts.isPlain()) {
      cancel();
      const target = u.view;
      plainRecheck = setTimeout(() => {
        plainRecheck = null;
        if (!hasLongLine(target.state.doc, limit)) opts.setPlain(target, false);
      }, 300);
      return;
    }
    const doc = u.state.doc;
    let long = false;
    u.changes.iterChangedRanges((_fa, _ta, fromB, toB) => {
      for (let pos = fromB; !long; ) {
        const line = doc.lineAt(pos);
        if (line.length > limit) long = true;
        if (line.to >= toB) break;
        pos = line.to + 1;
      }
    });
    if (long) opts.setPlain(u.view, true);
  });
  return { extension, cancel };
}

export function createCopyRecorder(onRecord: (text: string) => void): Extension {
  const record = (state: EditorState): void => {
    const text = state.selection.ranges
      .filter((r) => !r.empty)
      .map((r) => state.sliceDoc(r.from, r.to))
      .join('\n');
    if (text) onRecord(text);
  };
  return EditorView.domEventHandlers({
    copy: (_e, v) => {
      record(v.state);
      return false;
    },
    cut: (_e, v) => {
      record(v.state);
      return false;
    },
  });
}

export function computeCursorChangeInfo(state: EditorState): CursorChangeInfo {
  const { head } = state.selection.main;
  const mainLn = state.doc.lineAt(head);
  let selLen = 0;
  const touched = new Set<number>();
  for (const r of state.selection.ranges) {
    selLen += r.to - r.from;
    const sLn = state.doc.lineAt(r.from).number;
    const eLn =
      !r.empty && r.to > r.from && state.doc.lineAt(r.to).from === r.to
        ? state.doc.lineAt(r.to - 1).number
        : state.doc.lineAt(r.to).number;
    for (let ln = sLn; ln <= eLn; ln++) touched.add(ln);
  }
  return {
    line: mainLn.number,
    column: head - mainLn.from + 1,
    cursorCount: state.selection.ranges.length,
    selectedLines: touched.size,
    selectedChars: selLen,
    selectionLength: selLen,
    selections: state.selection.ranges.map((r) => ({ anchor: r.anchor, head: r.head })),
  };
}

const SPACE_TRIGGER_RE = /(?:^|[\s({,])(?:from|join|where|and|or|on|into|update|set|by|using|select)\s$/i;
const PUNCT_TRIGGER_LANGS = new Set(['js', 'jsx', 'ts', 'tsx', 'mjs', 'cjs', 'json', 'jsonc']);

export function createCompletionExtension(
  completionSource: CompletionSource | null,
  autoTriggerGate: ((state: EditorState, pos: number) => boolean) | null,
  getLangKey: () => string,
): Extension {
  if (!completionSource) return autocompletion({ activateOnTyping: true, maxRenderedOptions: 60 });
  const autoTrigger = EditorView.updateListener.of((u) => {
    if (!u.docChanged || !u.view.hasFocus) return;
    let fire = false;
    for (const tr of u.transactions) {
      if (!tr.isUserEvent('input.type') && !tr.isUserEvent('input.paste')) continue;
      tr.changes.iterChanges((_fa, _ta, _fb, _tb, ins) => {
        if (ins.length !== 1) return;
        const text = ins.toString();
        if (text === '.') fire = true;
        else if (text === ' ') {
          const head = u.state.selection.main.head;
          const back = u.state.sliceDoc(Math.max(0, head - 48), head);
          if (SPACE_TRIGGER_RE.test(back) || (/[({,]\s$/.test(back) && PUNCT_TRIGGER_LANGS.has(getLangKey()))) {
            fire = true;
          }
        }
      });
    }
    if (fire && (!autoTriggerGate || autoTriggerGate(u.state, u.state.selection.main.head))) {
      // A microtask, not a timer: it runs before the next key event, so an
      // Escape typed right after the trigger closes this completion instead
      // of the timer reopening it after the Escape (and over a later Run).
      const v = u.view;
      queueMicrotask(() => startCompletion(v));
    }
  });
  // Enter on a suggestion equal to the word just typed (`FROM users⏎`) is a newline, not a no-op accept.
  const enterOnTypedWord = Prec.highest(keymap.of([{ key: 'Enter', run: (v) => {
    const c = completionStatus(v.state) === 'active' ? selectedCompletion(v.state) : null;
    const text = c && (typeof c.apply === 'string' ? c.apply : c.apply ? null : c.label);
    const at = v.state.selection.main.head - (text?.length ?? 0);
    if (!text || at < 0 || v.state.sliceDoc(at, at + text.length) !== text || /[\w$]/.test(v.state.sliceDoc(Math.max(0, at - 1), at))) return false;
    closeCompletion(v);
    return insertNewlineAndIndent(v);
  } }]));
  // Ahead of autocompletion's own Prec.highest keymap, so it sees Enter first.
  return [enterOnTypedWord, autocompletion({ override: [completionSource], activateOnTyping: true, maxRenderedOptions: 40 }), autoTrigger];
}

export function splitSelectionIntoLinesSync(view: EditorView): boolean {
  const { state } = view;
  const next: SelectionRange[] = [];
  let changed = false;
  for (const r of state.selection.ranges) {
    const startLn = state.doc.lineAt(r.from).number;
    let endLn = state.doc.lineAt(r.to).number;
    if (!r.empty && r.to > r.from && state.doc.lineAt(r.to).from === r.to) {
      endLn = state.doc.lineAt(r.to - 1).number;
    }
    if (endLn <= startLn) {
      next.push(r);
      continue;
    }
    changed = true;
    for (let ln = startLn; ln <= endLn; ln++) {
      const line = state.doc.line(ln);
      next.push(EditorSelection.range(Math.max(line.from, r.from), Math.min(line.to, r.to)));
    }
  }
  if (!changed || !next.length) return false;
  view.dispatch({ selection: EditorSelection.create(next) });
  return true;
}

export function applyLinePrefixSuffixSync(view: EditorView, prefix: string, suffix: string): boolean {
  if ((!prefix && !suffix) || view.state.readOnly) return false;
  const { doc, selection } = view.state;
  const touched = new Set<number>();
  for (const r of selection.ranges) {
    const startLn = doc.lineAt(r.from).number;
    const endLn =
      !r.empty && r.to > r.from && doc.lineAt(r.to).from === r.to
        ? doc.lineAt(r.to - 1).number
        : doc.lineAt(r.to).number;
    for (let ln = startLn; ln <= endLn; ln++) touched.add(ln);
  }
  const lines = [...touched].sort((a, b) => a - b);
  if (!lines.length) return false;
  const changes: ChangeSpec[] = [];
  const cursors: SelectionRange[] = [];
  const delta = prefix.length + suffix.length;
  lines.forEach((ln, idx) => {
    const line = doc.line(ln);
    if (prefix.length) changes.push({ from: line.from, to: line.from, insert: prefix });
    if (suffix.length) changes.push({ from: line.to, to: line.to, insert: suffix });
    cursors.push(EditorSelection.cursor(line.to + (idx + 1) * delta));
  });
  view.dispatch({ changes, selection: EditorSelection.create(cursors, cursors.length - 1), userEvent: 'input', scrollIntoView: true });
  return true;
}

export function buildReadOnlyExtension(
  ro: boolean,
  ideMode: boolean,
  hk: { key: string; persist: boolean } | null | undefined,
  onSplitLines: () => void,
): Extension {
  if (ro) return EditorState.readOnly.of(true);
  return [
    EditorState.readOnly.of(false),
    closeBrackets(),
    EditorState.allowMultipleSelections.of(true),
    rectangularSelection(),
    crosshairCursor(),
    EditorView.clickAddsSelectionRange.of((e) => e.altKey && !e.shiftKey && !e.metaKey),
    Prec.highest(
      EditorView.domEventHandlers({
        mousedown(event, v) {
          if (!event.altKey || event.button !== 0 || event.shiftKey || event.metaKey || v.state.selection.ranges.length <= 1) {
            return false;
          }
          const pos = v.posAtCoords({ x: event.clientX, y: event.clientY });
          const hit = pos == null ? -1 : v.state.selection.ranges.findIndex((r) => r.empty && Math.abs(r.head - pos) <= 1);
          if (hit < 0) return false;
          event.preventDefault();
          v.dispatch({ selection: EditorSelection.create(v.state.selection.ranges.filter((_, i) => i !== hit)) });
          return true;
        },
        keydown(e, v) {
          if (e.altKey && e.shiftKey && !e.metaKey && !e.ctrlKey && (e.code === 'KeyI' || e.key === 'I' || e.key === 'i')) {
            if (splitSelectionIntoLinesSync(v)) {
              e.preventDefault();
              return true;
            }
            e.preventDefault();
            onSplitLines();
            return true;
          }
          return false;
        },
      }),
    ),
    keymap.of([...closeBracketsKeymap, ...historyKeymap]),
    history(ideMode || hk ? { minDepth: 500 } : undefined),
  ];
}

function foldOver(v: EditorView, ln: number): { from: number; to: number } | null {
  const line = v.state.doc.line(ln);
  let hit: { from: number; to: number } | null = null;
  foldedRanges(v.state).between(line.from, line.to, (from, to) => {
    if (from < line.to && to > line.from) {
      hit = { from, to };
      return false;
    }
  });
  return hit;
}

export function buildEditorFindProviderSpec(getView: () => EditorView | null): FindProvider {
  return {
    root: () => getView()?.dom ?? null,
    count: () => getView()?.state.doc.lines ?? 0,
    text: (i) => {
      const v = getView();
      return v && i < v.state.doc.lines ? v.state.doc.line(i + 1).text : '';
    },
    reveal: async (i) => {
      const v = getView();
      if (!v || i >= v.state.doc.lines) return;
      for (let n = 0, fold = foldOver(v, i + 1); fold && n < 32; n++, fold = foldOver(v, i + 1)) {
        v.dispatch({ effects: unfoldEffect.of(fold) });
      }
      v.dispatch({ effects: EditorView.scrollIntoView(v.state.doc.line(i + 1).from, { y: 'center' }) });
      await new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())));
    },
    rowElement: (i) => {
      const v = getView();
      if (!v || i >= v.state.doc.lines) return null;
      const from = v.state.doc.line(i + 1).from;
      if (from < v.viewport.from || from > v.viewport.to || foldOver(v, i + 1)) return null;
      const { node } = v.domAtPos(from);
      const el = node.nodeType === Node.ELEMENT_NODE ? (node as Element) : node.parentElement;
      return el?.closest('.cm-line') ?? null;
    },
  };
}

export function foldMarkerGutter(): Extension {
  return foldGutter({
    markerDOM(open) {
      const s = document.createElement('span');
      s.className = 'cm-fold-marker';
      s.textContent = open ? '⌄' : '›';
      return s;
    },
  });
}

export function replaceBufferContentSync(
  view: EditorView,
  nextContent: string,
  range?: { from: number; to: number },
): boolean {
  const normInsert = nextContent.indexOf('\r') >= 0 ? nextContent.replace(/\r\n?/g, '\n') : nextContent;
  if (!range) {
    const main = view.state.selection.main;
    const upd = computeMinimalTextUpdate(view.state.doc.toString(), normInsert, main.anchor, main.head);
    if (!upd) return false;
    view.dispatch({
      changes: { from: upd.from, to: upd.to, insert: upd.insert },
      selection: EditorSelection.range(upd.anchor, upd.head),
      scrollIntoView: false,
      userEvent: 'input.complete',
    });
    return true;
  }
  const docLen = view.state.doc.length;
  const from = Math.max(0, Math.min(docLen, range.from));
  const to = Math.max(from, Math.min(docLen, range.to));
  const newDocLen = Math.max(0, docLen - (to - from) + normInsert.length);
  const nextCursor = Math.max(0, Math.min(newDocLen, from + normInsert.length));
  view.dispatch({
    changes: { from, to, insert: normInsert },
    selection: EditorSelection.cursor(nextCursor),
    scrollIntoView: true,
    userEvent: 'input.complete',
  });
  return true;
}

export function securityFindingsKey(items: readonly { line: number; message: string }[]): string {
  return items.length === 0 ? '' : items.map((x) => `${x.line}:${x.message}`).join('\u0000');
}

export function applySavedSelectionIfDefault(
  st: EditorState,
  savedPos: { anchor: number; head: number } | null | undefined,
): EditorState {
  if (!savedPos || (savedPos.anchor <= 0 && savedPos.head <= 0)) return st;
  const curSel = st.selection.main;
  if (curSel.anchor !== 0 || curSel.head !== 0) return st;
  return st.update({ selection: clampSelectionToDoc(st.doc.length, savedPos.anchor, savedPos.head) }).state;
}

const pendingRevealCancels = new WeakMap<EditorView, () => void>();

export function cancelPendingReveal(view: EditorView | null | undefined): void {
  if (!view) return;
  const cancel = pendingRevealCancels.get(view);
  if (cancel) { pendingRevealCancels.delete(view); cancel(); }
}

export function revealEditorLine(getView: () => EditorView | null, line: number, col?: number | null,
  canFocus?: (editor: HTMLElement) => boolean): void {
  const v = getView();
  if (!v || v.state.doc.lines === 0) return;
  cancelPendingReveal(v);
  const initialDoc = v.state.doc, initialSel = v.state.selection.main;
  const lineInfo = initialDoc.line(Math.max(1, Math.min(line, initialDoc.lines)));
  const pos = col != null && col > 0 ? Math.min(lineInfo.from + (col - 1), lineInfo.to) : lineInfo.from;
  let canceled = false, rafId: number | null = null;
  const dom = v.dom, events = ['pointerdown', 'mousedown', 'keydown', 'touchstart'] as const;
  const cleanup = (): void => { if (dom?.removeEventListener) for (const ev of events) dom.removeEventListener(ev, cancel, true); };
  const cancel = (): void => {
    if (canceled) return;
    canceled = true;
    if (rafId !== null && typeof cancelAnimationFrame === 'function') { cancelAnimationFrame(rafId); rafId = null; }
    cleanup();
    if (pendingRevealCancels.get(v) === cancel) pendingRevealCancels.delete(v);
  };
  pendingRevealCancels.set(v, cancel);
  if (dom?.addEventListener) for (const ev of events) dom.addEventListener(ev, cancel, true);
  rafId = requestAnimationFrame(() => {
    rafId = null; cleanup();
    if (pendingRevealCancels.get(v) === cancel) pendingRevealCancels.delete(v);
    if (canceled) return;
    const cur = getView();
    if (!cur || cur !== v || cur.state.doc.lines === 0 || cur.dom?.isConnected === false || cur.state.doc !== initialDoc) return;
    const curSel = cur.state.selection.main;
    if (curSel.anchor !== initialSel.anchor || curSel.head !== initialSel.head) return;
    const clampedPos = Math.max(0, Math.min(cur.state.doc.length, pos));
    try {
      cur.dispatch({ selection: { anchor: clampedPos, head: clampedPos }, effects: EditorView.scrollIntoView(clampedPos, { y: 'center' }) });
      // Opening the palette while a saved tab mounts must still reveal the
      // cursor, without pulling keyboard focus out of the new dialog.
      if (!canFocus || canFocus(cur.dom)) cur.focus();
    } catch { /* doc replaced mid-flight */ }
  });
}

function sanitizeSavedJson(json: { doc: string; [k: string]: unknown }): { doc: string; [k: string]: unknown } {
  const docLen = typeof json.doc === 'string' ? json.doc.length : 0;
  const sel = json.selection as { main?: number; ranges?: Array<{ anchor?: number; head?: number }> } | undefined;
  if (!sel || !Array.isArray(sel.ranges) || sel.ranges.length === 0) return json;
  const ranges = sel.ranges.map((r) => clampSelectionToDoc(docLen, r?.anchor ?? 0, r?.head ?? 0));
  const main = typeof sel.main === 'number' && sel.main >= 0 && sel.main < ranges.length ? sel.main : 0;
  return { ...json, selection: { main, ranges } };
}

export function restoreOrCreateEditorState(opts: {
  filePath: string;
  fileContent: string;
  doc: Text | null;
  savedContent?: string | null;
  baseExtensions: Extension[];
  ideMode: boolean;
  readOnly: boolean;
  hk: { key: string; persist: boolean } | null;
  coreHistMod: typeof CmIdeHistType | null;
  onRestoredDraft: (draft: string) => void;
}): { state: EditorState; scrollTop: number | null } {
  if (opts.ideMode && !opts.readOnly && opts.coreHistMod) {
    const restored = opts.coreHistMod.restoreDurableIdeState(
      opts.filePath,
      opts.fileContent,
      opts.savedContent,
      opts.baseExtensions,
    );
    if (restored) {
      if (restored.restoredDraft != null) opts.onRestoredDraft(restored.restoredDraft);
      return { state: restored.state, scrollTop: restored.scrollTop };
    }
  }
  if (opts.hk?.persist) prepareEditorHistory();
  const saved = opts.hk ? loadEditorState(opts.hk.key) : null;
  if (saved && (!saved.fromDisk || saved.json.doc === opts.fileContent)) {
    try {
      const safeJson = sanitizeSavedJson(saved.json);
      let st = EditorState.fromJSON(safeJson, { extensions: opts.baseExtensions }, { history: historyField });
      if (st.doc.toString() !== opts.fileContent) {
        const clamped = clampSelectionToDoc(opts.fileContent.length, st.selection.main.anchor, st.selection.main.head);
        st = st.update({ changes: { from: 0, to: st.doc.length, insert: opts.fileContent }, selection: clamped }).state;
      }
      return { state: st, scrollTop: saved.scrollTop };
    } catch {
      /* incompatible JSON */
    }
  }
  return {
    state: EditorState.create({ doc: opts.doc ?? opts.fileContent, extensions: opts.baseExtensions }),
    scrollTop: null,
  };
}

export function parkEditorHistory(opts: {
  forPath: string;
  state: EditorState;
  scrollTop: number;
  readOnly: boolean;
  ideMode: boolean;
  diskSaved?: string | null;
  langReady: boolean;
  language: string | undefined;
  coreHistMod: typeof CmIdeHistType | null;
  historyKey?: ((p: string) => { key: string; persist: boolean } | null) | null;
}): void {
  if (opts.readOnly || !opts.forPath) return;
  let cachedJson: { doc: string; [k: string]: unknown } | null = null;
  const getJson = (): { doc: string; [k: string]: unknown } | null => {
    if (cachedJson) return cachedJson;
    try {
      cachedJson = opts.state.toJSON({ history: historyField }) as { doc: string; [k: string]: unknown };
    } catch {
      cachedJson = null;
    }
    return cachedJson;
  };
  if (opts.ideMode && opts.coreHistMod) {
    const stateJson = getJson();
    if (stateJson) {
      opts.coreHistMod.setSingletonIdeState(opts.forPath, {
        stateJson,
        scroll: null,
        scrollTop: opts.scrollTop,
        chars: opts.state.doc.length,
        langReady: opts.langReady,
        language: opts.language,
        updatedAt: Date.now(),
      });
    }
    opts.coreHistMod.persistIdeUndoJournal(opts.forPath, opts.state, opts.diskSaved, opts.scrollTop);
  }
  const hk = opts.historyKey?.(opts.forPath);
  if (!hk) return;
  const json = getJson();
  if (json) saveEditorState(hk.key, json, opts.scrollTop, hk.persist && opts.state.doc.length <= PERSIST_MAX_BYTES);
}

export interface KeptTabFingerprint {
  readOnly: boolean;
  placeholder: string;
  wrap: boolean;
  themeKey: string;
  plain: boolean;
  completionSource: CompletionSource | null;
  securityKey: string;
  coverage: unknown;
  ideKeymapPreset: 'jetbrains' | 'standard' | 'vim';
  indentKey: string;
  ideMounted: boolean;
  ideProps: Record<string, unknown[]> | null;
  ariaLabel: string;
}

export interface KeptTabStateEntry {
  state: EditorState;
  scroll: StateEffect<unknown>;
  chars: number;
  dialect: SqlDialectName;
  langReady: boolean;
  language: string | undefined;
  savedContent?: string | null;
  meta?: KeptTabFingerprint;
}

export const IDE_MAX_KEPT = 12;

export function createEditorStateCache() {
  const keptStates = new Map<string, KeptTabStateEntry>();
  const lightTabMeta = new Map<string, { scrollTop: number; anchor: number; head: number }>();
  const MAX_KEPT = 12;
  const KEPT_MAX_CHARS = 512_000;
  const IDE_MAX_TOTAL_CHARS = 8 * 1024 * 1024;
  const MAX_META = 300;
  const totalChars = (): number => {
    let s = 0;
    for (const k of keptStates.values()) s += k.chars;
    return s;
  };

  return {
    keptStates,
    lightTabMeta,
    saveLightMeta(forPath: string, scrollTop: number, anchor: number, head: number): void {
      if (!forPath) return;
      lightTabMeta.delete(forPath);
      lightTabMeta.set(forPath, { scrollTop, anchor, head });
      while (lightTabMeta.size > MAX_META) {
        const oldest = lightTabMeta.keys().next().value;
        if (oldest === undefined) break;
        lightTabMeta.delete(oldest);
      }
    },
    stashOutgoing(
      fromPath: string,
      entry: KeptTabStateEntry,
      ideMode: boolean,
      onEvict: (p: string, st: EditorState, savedContent?: string | null) => void,
    ): void {
      keptStates.delete(fromPath);
      if (entry.chars <= KEPT_MAX_CHARS) keptStates.set(fromPath, entry);
      const maxKept = ideMode ? IDE_MAX_KEPT : MAX_KEPT;
      while (keptStates.size > maxKept || (ideMode && keptStates.size > 1 && totalChars() > IDE_MAX_TOTAL_CHARS)) {
        const oldest = keptStates.keys().next().value;
        if (oldest === undefined) break;
        const ev = keptStates.get(oldest);
        if (ev) onEvict(oldest, ev.state, ev.savedContent);
        keptStates.delete(oldest);
      }
    },
    takeKept(toPath: string): KeptTabStateEntry | undefined {
      const k = keptStates.get(toPath);
      keptStates.delete(toPath);
      return k;
    },
    evict(
      paths: Iterable<string> | 'all',
      historyKey?: ((p: string) => { key: string; persist: boolean } | null) | null,
    ): void {
      if (paths === 'all') {
        if (historyKey) {
          for (const p of keptStates.keys()) {
            const hk = historyKey(p);
            if (hk) forgetEditorState(hk.key);
          }
        }
        keptStates.clear();
        lightTabMeta.clear();
        return;
      }
      for (const p of paths) {
        keptStates.delete(p);
        lightTabMeta.delete(p);
        if (historyKey) {
          const hk = historyKey(p);
          if (hk) forgetEditorState(hk.key);
        }
      }
    },
    drainAndClear(onEach: (p: string, st: EditorState, savedContent?: string | null) => void): void {
      for (const [p, k] of keptStates) onEach(p, k.state, k.savedContent);
      keptStates.clear();
      lightTabMeta.clear();
    },
  };
}

// Re-exported so the shared editor needs no extra import line (see cm-outside-text.ts).
export { outsideText, restoresText } from './cm-outside-text.ts';

/** Marks the lines of a range (`setRunMark.of({ from, to })`, null clears):
 *  the query editor's statement that ⌘↵ will run. Mapped through edits until
 *  the next mark arrives. */
export const setRunMark = StateEffect.define<{ from: number; to: number } | null>();
const runMarkLine = Decoration.line({ class: 'cm-run-stmt' });
export const runMarkField = [
  StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(deco, tr) {
      const e = tr.effects.findLast((x) => x.is(setRunMark));
      if (!e) return deco.map(tr.changes);
      const doc = tr.state.doc, m = e.value as { from: number; to: number } | null;
      if (!m || m.to > doc.length) return Decoration.none;
      const marks = [];
      for (let n = doc.lineAt(m.from).number, last = doc.lineAt(m.to).number; n <= last; n++) marks.push(runMarkLine.range(doc.line(n).from));
      return Decoration.set(marks);
    },
    provide: (f) => EditorView.decorations.from(f),
  }),
  EditorView.baseTheme({ '.cm-run-stmt': { boxShadow: 'inset 2px 0 0 var(--border-strong)' } }),
];
