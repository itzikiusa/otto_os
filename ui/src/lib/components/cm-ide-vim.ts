// The Vim keymap preset (rc.7 should #6): @replit/codemirror-vim (MIT), fetched only
// when a person picks Vim, so no other editor pays for it. `:w` saves through the IDE's
// write path (the save ⌘S and the tab's Save run: format on save, Local History).
// The app's ⌘ chords (⌘1, ⌘B, ⌥⌘B, ⌘J, ⌘S, …) keep working in Normal mode: Vim binds
// no ⌘ key, so it hands them on, and keys.ts claims its chords before the editor sees them.
import { Compartment, Facet, Prec, type Extension } from '@codemirror/state';
import { EditorView, ViewPlugin } from '@codemirror/view';

type VimModule = typeof import('@replit/codemirror-vim');

/** The editor's own save (CodeEditor `onSave`); `:w` runs it. */
const vimSave = Facet.define<() => void, (() => void) | null>({ combine: (v) => v[v.length - 1] ?? null });
const vimSlot = new Compartment();
let vimMod: VimModule | null = null;
let loading: Promise<VimModule> | null = null;

// The block cursor in the app's accent (Vim's own is a fixed pink).
const vimTheme = Prec.highest(EditorView.theme({
  '.cm-fat-cursor': { background: 'var(--accent-solid)', color: 'var(--accent-contrast) !important' },
  '&:not(.cm-focused) .cm-fat-cursor': { background: 'none', outline: 'solid 1px var(--accent-solid)' },
}));
const vimNow = (m: VimModule): Extension => [vimTheme, Prec.highest(m.vim({ status: true }))];

function loadVim(): Promise<VimModule> {
  return (loading ??= import('@replit/codemirror-vim').then((m) => {
    m.Vim.defineEx('write', 'w', (cm) => (cm.cm6 as { state: { facet: (f: typeof vimSave) => (() => void) | null } }).state.facet(vimSave)?.());
    return (vimMod = m);
  }));
}

/** Fills the slot once the module is in (the first Vim editor waits one fetch). */
const vimLoader = ViewPlugin.define((view) => {
  let live = true;
  void loadVim().then((m) => { if (live) view.dispatch({ effects: vimSlot.reconfigure(vimNow(m)) }); });
  return { destroy: () => { live = false; } };
});

export function ideVimExtension(onSave: () => void): Extension {
  return [vimSave.of(onSave), vimSlot.of(vimMod ? vimNow(vimMod) : []), vimMod ? [] : vimLoader];
}
