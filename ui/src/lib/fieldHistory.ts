// Undo / redo in a text field never replays a step the field has moved past.
//
// WHY this exists: the engine (WebKit in the desktop app; Chromium too) keeps
// ONE undo list for the page and keeps a field's steps when code replaces its value.
// A conversation's composer is emptied by code on every send, and the same
// conversation can be open in two places sharing one draft, so ⌘Z / ⇧⌘Z went
// on to replay typing against text that was no longer there: a sent message
// came back doubled ("hello therehello thereworld"), and a step that belonged
// to the hidden copy pulled focus out of the composer.
//
// The list cannot be read or cleared. Every step does announce itself
// (`beforeinput` historyUndo / historyRedo, cancellable), so each field keeps
// a trail of the values its own edits produced, and a step runs only while the
// field is on that trail and has somewhere to go on it. A value set by code
// starts a new trail.
//
// A cancelled step is not gone: the engine moves it to the other list all the
// same, so it comes back first in the other direction. `parked` and `over`
// count those, and they are cancelled again on the way back.
//
// Chromium does both things too (checked in both engines), so the guard is not
// engine-gated. CodeMirror and xterm keep their own history and are left alone.

type Field = HTMLTextAreaElement | HTMLInputElement;
interface Trail {
  /** Marks of the values the field's own edits produced, oldest first. */
  seen: number[];
  /** Where the field is on `seen`. */
  at: number;
  /** Cancelled undo steps now waiting on the redo side. */
  parked: number;
  /** Cancelled redo steps now waiting on the undo side. */
  over: number;
  /** `edits` when `parked` was last counted: any new edit empties the redo side. */
  edits: number;
}
type FieldEvent = Pick<InputEvent, 'inputType' | 'target' | 'isTrusted'>;

const trails = new WeakMap<Element, Trail>();
/** Steps remembered per field; older ones can no longer be undone. */
const DEPTH = 200;
/** Edits made anywhere on the page. */
let edits = 0;

/** FNV-1a: a draft can be long, and the trail only compares. */
function mark(value: string): number {
  let h = 2166136261 ^ value.length;
  for (let i = 0; i < value.length; i++) h = Math.imul(h ^ value.charCodeAt(i), 16777619);
  return h >>> 0;
}

function fieldOf(e: FieldEvent): Field | null {
  const el = e.target as Element | null;
  if (!el || (el.tagName !== 'TEXTAREA' && el.tagName !== 'INPUT') || el.closest?.('.xterm')) return null;
  return el as Field;
}

const isHistory = (type: string): boolean => type === 'historyUndo' || type === 'historyRedo';

/** The field's trail, started over when code changed the value since its last
 *  edit: the steps on the undo side no longer apply to it. */
function trailOf(el: Field, now: number): Trail {
  let trail = trails.get(el);
  if (!trail) trails.set(el, (trail = { seen: [now], at: 0, parked: 0, over: 0, edits }));
  if (trail.edits !== edits) { trail.parked = 0; trail.edits = edits; }
  if (trail.seen[trail.at] !== now) { trail.seen = [now]; trail.at = 0; trail.over = 0; }
  return trail;
}

/** `beforeinput`: true when this undo / redo step must not run. */
export function staleHistoryStep(e: FieldEvent): boolean {
  const el = fieldOf(e);
  if (!el) return false;
  const trail = trailOf(el, mark(el.value));
  if (!isHistory(e.inputType)) return false;
  // A kept-alive page, the page behind a dialog: nobody is editing there.
  const hidden = !!el.closest?.('[inert]');
  if (e.inputType === 'historyUndo') {
    if (trail.over > 0) trail.over--;
    else if (hidden || trail.at === 0) trail.parked++;
    else return false;
  } else if (trail.parked > 0) trail.parked--;
  else if (hidden || trail.at === trail.seen.length - 1) trail.over++;
  else return false;
  return true;
}

/** `input`: record where the field's own edit, undo or redo left it. */
export function noteFieldInput(e: FieldEvent): void {
  const el = fieldOf(e);
  // A synthetic event follows a change made by code; the next step sees it.
  if (!el || !e.isTrusted) return;
  const now = mark(el.value);
  const trail = trails.get(el);
  if (!trail) return void trailOf(el, now);
  if (isHistory(e.inputType)) {
    // One step can cover several edits. When a value repeats, take the reading
    // that allows fewer further steps: a refused step is only lost history.
    const to = e.inputType === 'historyUndo' ? trail.seen.indexOf(now) : trail.seen.lastIndexOf(now);
    const moved = e.inputType === 'historyUndo' ? to < trail.at : to > trail.at;
    if (to < 0 || !moved) return void trailOf(el, now);
    trail.at = to;
    return;
  }
  // A new edit empties the redo side for every field (`edits`), and lands
  // above any cancelled redo left on the undo side: start from here.
  edits++;
  trail.parked = 0;
  trail.edits = edits;
  trail.seen = trail.over > 0 ? [trail.seen[trail.at], now] : [...trail.seen.slice(Math.max(0, trail.at + 2 - DEPTH), trail.at + 1), now];
  trail.at = trail.seen.length - 1;
  trail.over = 0;
}

/** Install on the document. Returns the uninstall fn. */
export function installFieldHistoryGuard(target: Pick<Document, 'addEventListener' | 'removeEventListener'> = document): () => void {
  const before = (e: Event) => { if (staleHistoryStep(e as InputEvent)) e.preventDefault(); };
  const after = (e: Event) => noteFieldInput(e as InputEvent);
  target.addEventListener('beforeinput', before, true);
  target.addEventListener('input', after, true);
  return () => {
    target.removeEventListener('beforeinput', before, true);
    target.removeEventListener('input', after, true);
  };
}
