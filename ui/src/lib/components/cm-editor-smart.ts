// Smart auto-indentation, minimal external-format text diffs, and bounded
// 300-entry `sessionStorage` cursor/scroll position persistence for `CodeEditor`.

import { completionStatus } from '@codemirror/autocomplete';
import { indentWithTab } from '@codemirror/commands';
import { indentUnit } from '@codemirror/language';
import { EditorSelection, EditorState, Prec, StateEffect, StateField, type Extension } from '@codemirror/state';
import { EditorView, keymap } from '@codemirror/view';
import {
  clearIdeViewPositions,
  getIdeViewPosition,
  MAX_IDE_VIEW_POSITIONS,
  saveIdeViewPosition,
} from './cm-editor-view-position.ts';
import {
  clampSelectionToDoc,
  computeMinimalTextUpdate,
  extOf,
  isMakefilePath,
  langExtOf,
} from './cm-editor-helpers.ts';

export {
  clampSelectionToDoc,
  clearIdeViewPositions,
  computeMinimalTextUpdate,
  extOf,
  getIdeViewPosition,
  langExtOf,
  MAX_IDE_VIEW_POSITIONS,
  saveIdeViewPosition,
};

export function useTabsForLang(filePath: string, hint?: string): boolean {
  const ext = extOf(filePath);
  const lang = (hint ?? '').toLowerCase();
  if (ext === 'go' || lang === 'go' || lang === 'golang') return true;
  if (isMakefilePath(filePath) || lang === 'makefile') return true;
  return false;
}

export function resolveIndentUnit(filePath: string, language?: string, tabSize = 4): string {
  if (useTabsForLang(filePath, language)) return '\t';
  const width = Number.isFinite(tabSize) ? Math.max(1, Math.min(8, Math.round(tabSize))) : 4;
  return ' '.repeat(width);
}

export function computeSmartEnterEdit(
  docText: string,
  pos: number,
  unit: string,
  lang: string,
): { from: number; to: number; insert: string; cursorPos: number } {
  const p = Math.max(0, Math.min(docText.length, pos));
  const lineStart = docText.lastIndexOf('\n', Math.max(0, p - 1)) + 1;
  const nlAfter = docText.indexOf('\n', p);
  const lineEnd = nlAfter >= 0 ? nlAfter : docText.length;
  return computeSmartEnterOnLine(docText.slice(lineStart, lineEnd), p - lineStart, lineStart, unit, lang);
}

function computeSmartEnterOnLine(
  lineText: string,
  relPos: number,
  lineStart: number,
  unit: string,
  lang: string,
): { from: number; to: number; insert: string; cursorPos: number } {
  const baseIndent = /^[ \t]*/.exec(lineText.slice(0, relPos))?.[0] ?? '';
  let trimRelFrom = relPos;
  while (trimRelFrom > baseIndent.length && (lineText[trimRelFrom - 1] === ' ' || lineText[trimRelFrom - 1] === '\t')) {
    trimRelFrom--;
  }
  let trimRelTo = relPos;
  while (trimRelTo < lineText.length && (lineText[trimRelTo] === ' ' || lineText[trimRelTo] === '\t')) {
    trimRelTo++;
  }
  const from = lineStart + trimRelFrom;
  const to = lineStart + trimRelTo;
  const prevCh = trimRelFrom > 0 ? lineText[trimRelFrom - 1] : '';
  const nextCh = trimRelTo < lineText.length ? lineText[trimRelTo] : '';

  if (
    (prevCh === '{' && nextCh === '}') ||
    (prevCh === '(' && nextCh === ')') ||
    (prevCh === '[' && nextCh === ']')
  ) {
    const inner = `\n${baseIndent}${unit}`;
    const insert = `${inner}\n${baseIndent}`;
    return { from, to, insert, cursorPos: from + inner.length };
  }

  const beforeCode = lineText.slice(0, trimRelFrom).replace(/(?:\/\/|#).*$/, '').trimEnd();
  const lastCodeCh = beforeCode[beforeCode.length - 1] ?? '';
  const normLang = lang.toLowerCase();
  const isColonLang = normLang === 'py' || normLang === 'pyi' || normLang === 'python' || normLang === 'yaml' || normLang === 'yml';
  const shouldIndent =
    lastCodeCh === '{' ||
    lastCodeCh === '(' ||
    lastCodeCh === '[' ||
    (isColonLang && lastCodeCh === ':') ||
    (lastCodeCh === ':' && /^(?:case\b|default\b)/.test(beforeCode.trimStart()));

  const insert = shouldIndent ? `\n${baseIndent}${unit}` : `\n${baseIndent}`;
  return { from, to, insert, cursorPos: from + insert.length };
}

export const setTabMovesFocusEffect = StateEffect.define<boolean>();

/** Accessibility escape hatch: when toggled on (`Ctrl-m`), `Tab` / `Shift-Tab` leaves the editor instead of indenting. */
export const tabMovesFocusField = StateField.define<boolean>({
  create: () => false,
  update(val, tr) {
    for (const ef of tr.effects) {
      if (ef.is(setTabMovesFocusEffect)) return ef.value;
    }
    return val;
  },
  provide: (f) =>
    EditorView.editorAttributes.from(f, (on): Record<string, string> =>
      on ? { 'data-tab-moves-focus': 'true' } : {},
    ),
});

export function isTabMovesFocus(state: EditorState): boolean {
  return state.field(tabMovesFocusField, false) ?? false;
}

export function toggleTabMovesFocus(view: EditorView): boolean {
  const next = !isTabMovesFocus(view.state);
  view.dispatch({ effects: setTabMovesFocusEffect.of(next) });
  return true;
}

export function createSmartIndentExtension(
  getUnit: () => string,
  getLang: () => string,
  getFilePath?: () => string | null,
): Extension {
  const unit = getUnit();
  const tabWidth = unit === '\t' ? 4 : Math.max(1, unit.length);

  const enterBinding = Prec.high(
    keymap.of([
      {
        key: 'Enter',
        run: (view) => {
          if (view.state.readOnly || completionStatus(view.state) === 'active' || view.state.selection.ranges.length > 1) {
            return false;
          }
          const sel = view.state.selection.main;
          const curUnit = getUnit();
          if (!sel.empty) {
            const line = view.state.doc.lineAt(sel.from);
            const baseIndent = /^[ \t]*/.exec(line.text.slice(0, sel.from - line.from))?.[0] ?? '';
            const ins = `\n${baseIndent}`;
            view.dispatch({
              changes: { from: sel.from, to: sel.to, insert: ins },
              selection: EditorSelection.cursor(sel.from + ins.length),
              scrollIntoView: true,
              userEvent: 'input',
            });
            return true;
          }
          const line = view.state.doc.lineAt(sel.head);
          const edit = computeSmartEnterOnLine(line.text, sel.head - line.from, line.from, curUnit, getLang());
          view.dispatch({
            changes: { from: edit.from, to: edit.to, insert: edit.insert },
            selection: EditorSelection.cursor(edit.cursorPos),
            scrollIntoView: true,
            userEvent: 'input',
          });
          return true;
        },
      },
    ]),
  );

  const closeDedentHandler = EditorView.inputHandler.of((view, from, to, text) => {
    if (view.state.readOnly || from !== to || (text !== '}' && text !== ')' && text !== ']')) return false;
    const line = view.state.doc.lineAt(from);
    const before = line.text.slice(0, from - line.from);
    if (!before || !/^[ \t]+$/.test(before)) return false;
    const curUnit = getUnit();
    let dedented = before;
    if (before.endsWith(curUnit)) {
      dedented = before.slice(0, before.length - curUnit.length);
    } else if (before.endsWith('\t')) {
      dedented = before.slice(0, -1);
    } else {
      dedented = before.slice(0, Math.max(0, before.length - tabWidth));
    }
    if (dedented === before) return false;
    const ins = `${dedented}${text}`;
    view.dispatch({
      changes: { from: line.from, to: from, insert: ins },
      selection: EditorSelection.cursor(line.from + ins.length),
      userEvent: 'input.type',
    });
    return true;
  });

  const pasteIndentObserver = EditorView.updateListener.of((update) => {
    if (!update.docChanged || typeof window === 'undefined') return;
    const pasteTr = update.transactions.find((tr) => tr.isUserEvent('input.paste'));
    if (!pasteTr) return;
    let firstInsertLine = 0;
    const fragments: string[] = [];
    pasteTr.changes.iterChanges((_fromA, _toA, fromB, _toB, inserted) => {
      const text = inserted.toString();
      if (!text) return;
      if (firstInsertLine === 0) {
        firstInsertLine = update.state.doc.lineAt(Math.max(0, Math.min(update.state.doc.length, fromB))).number;
      }
      fragments.push(text);
    });
    if (firstInsertLine === 0 || fragments.length === 0) return;
    const editorPath =
      getFilePath?.() ||
      update.view.dom.closest('[data-editor-path]')?.getAttribute('data-editor-path') ||
      null;
    window.dispatchEvent(
      new CustomEvent('otto:ide-editor-paste', {
        detail: {
          path: editorPath,
          beforeDocumentText: update.startState.doc.toString(),
          afterDocumentText: update.state.doc.toString(),
          pastedFragment: fragments.join('\n'),
          insertStartLine: firstInsertLine,
        },
      }),
    );
  });

  return [
    EditorState.tabSize.of(tabWidth),
    indentUnit.of(unit),
    tabMovesFocusField,
    enterBinding,
    closeDedentHandler,
    pasteIndentObserver,
    keymap.of([
      { key: 'Ctrl-m', run: toggleTabMovesFocus },
      {
        key: 'Tab',
        run: (view) => (isTabMovesFocus(view.state) ? false : Boolean(indentWithTab.run?.(view))),
        shift: (view) => (isTabMovesFocus(view.state) ? false : Boolean(indentWithTab.shift?.(view))),
      },
    ]),
  ];
}

export function attachScrollPositionTracker(
  view: EditorView,
  getCtx: () => { root: string; filePath: string },
): () => void {
  const onScroll = () => {
    const { root, filePath } = getCtx();
    if (!filePath) return;
    const sel = view.state.selection.main;
    saveIdeViewPosition(root, filePath, {
      anchor: sel.anchor,
      head: sel.head,
      scrollTop: view.scrollDOM.scrollTop,
    });
  };
  view.scrollDOM.addEventListener('scroll', onScroll, { passive: true });
  return () => view.scrollDOM.removeEventListener('scroll', onScroll);
}
