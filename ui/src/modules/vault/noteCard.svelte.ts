// Whether a typed note shows its full card (owners, key fields, expected
// sections, links) under the title. The facts line opens it for the note being
// read; the note's ⋯ menu decides it for every note and is remembered.
import { lsGet, lsSet } from '../../lib/storage';

const KEY = 'otto.vault.structuredView';

export class NoteCard {
  #always = $state(lsGet(KEY) === 'on');
  #one = $state.raw<{ note: string; open: boolean } | null>(null);

  /** `note` names the open note (vault id and path). */
  isOpen(note: string): boolean {
    return this.#one?.note === note ? this.#one.open : this.#always;
  }
  /** This note only, until another one is opened. */
  flip(note: string): void {
    this.#one = { note, open: !this.isOpen(note) };
  }
  /** Every note from now on. */
  remember(note: string): void {
    const next = !this.isOpen(note);
    this.#one = null;
    this.#always = next;
    lsSet(KEY, next ? 'on' : 'off');
  }
}

export const noteCard = new NoteCard();
