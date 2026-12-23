// Editor colours from the app's own tokens (CodeEditor's `tokens`), for text that
// is part of a page: the API client's request and response. It sits on the
// page's own background in both schemes, in the app's typewriter font.
import { EditorView } from '@codemirror/view';
import type { Extension } from '@codemirror/state';
import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
import { tags as t } from '@lezer/highlight';

const surface = (dark: boolean): Extension => EditorView.theme(
  {
    '&': { color: 'var(--text)', backgroundColor: 'transparent' },
    '.cm-scroller': { fontFamily: 'var(--font-mono)', lineHeight: 'inherit' },
    '.cm-content': { caretColor: 'var(--text)' },
    '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text)' },
    '.cm-selectionBackground, &.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground': { backgroundColor: 'var(--accent-line)' },
    '.cm-activeLine': { backgroundColor: 'color-mix(in srgb, var(--text-dim) 8%, transparent)' },
    '.cm-gutters': { backgroundColor: 'transparent', color: 'var(--text-dim)', border: 'none' },
    '.cm-activeLineGutter': { backgroundColor: 'transparent' },
    '.cm-foldPlaceholder': { backgroundColor: 'var(--surface-2)', border: '1px solid var(--border)', color: 'var(--text-dim)' },
    '&.cm-focused .cm-matchingBracket': { backgroundColor: 'var(--accent-soft-strong)', color: 'inherit' },
    '&.cm-focused .cm-nonmatchingBracket': { backgroundColor: 'var(--danger-soft)', color: 'var(--danger)' },
    '.cm-searchMatch': { backgroundColor: 'var(--warning-soft)' },
    '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'var(--accent-soft-strong)' },
    '.cm-panels': { backgroundColor: 'var(--surface-2)', color: 'var(--text)' },
    '.cm-tooltip': { backgroundColor: 'var(--surface)', border: '1px solid var(--border-strong)', color: 'var(--text)' },
    '.cm-tooltip-autocomplete ul li[aria-selected]': { backgroundColor: 'var(--accent-soft-strong)', color: 'var(--text)' },
  },
  { dark },
);

const marks = syntaxHighlighting(HighlightStyle.define([
  { tag: [t.propertyName, t.tagName, t.keyword, t.heading], color: 'var(--accent-text)' },
  { tag: [t.string, t.special(t.string), t.regexp], color: 'var(--success)' },
  { tag: [t.number, t.bool, t.null, t.atom, t.attributeName], color: 'var(--warning)' },
  { tag: [t.typeName, t.className, t.link, t.url], color: 'var(--info)' },
  { tag: [t.comment, t.meta, t.processingInstruction], color: 'var(--text-dim)' },
  { tag: t.invalid, color: 'var(--danger)' },
  { tag: t.strong, fontWeight: '600' },
  { tag: t.emphasis, fontStyle: 'italic' },
]));

const surfaces = { light: surface(false), dark: surface(true) };

export function tokenTheme(scheme: 'light' | 'dark', plain: boolean): Extension {
  return plain ? surfaces[scheme] : [surfaces[scheme], marks];
}
