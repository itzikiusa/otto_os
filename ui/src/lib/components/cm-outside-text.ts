// Marks a transaction whose text came from OUTSIDE the editor's own typing: a reload from
// disk, the store applying a value (an agent proposal, a reformat), a collab peer.
//
// Not `Transaction.remote`: CodeMirror's history leaves remote changes out of the local undo
// stack, and ⌘Z must still undo an applied proposal or a reformat. This annotation only tells
// position-keeping extensions (the IDE's breakpoints) not to carry their marks along.

import { Annotation, type Transaction } from '@codemirror/state';

export const outsideText = Annotation.define<boolean>();

/** Undo or redo is among them: the text came back, nobody typed it. */
export const restoresText = (trs: readonly Transaction[]): boolean => trs.some((tr) => tr.docChanged && (tr.isUserEvent('undo') || tr.isUserEvent('redo')));
