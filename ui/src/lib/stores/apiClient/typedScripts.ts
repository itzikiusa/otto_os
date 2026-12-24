// Which scripts a person wrote in this window, by the place of their editor. Only
// such a text runs without the question before a script that is new here; one
// that came with an import, a repository, a preset or an agent is not in here.

const texts = new Map<string, string>();

export const typedScripts = {
  /** The editor at `place` changed: the new text is the person's own when what
   *  was there before was. Undo and redo can bring back a text from elsewhere
   *  into an emptied editor, so what they restored is nobody's. */
  edited(place: string, before: string, after: string, restored = false): void {
    if (!restored && (!before.trim() || texts.get(place) === before)) texts.set(place, after);
    else texts.delete(place);
  },
  /** The person wrote or read exactly `code`. */
  known(place: string, code: string): void { texts.set(place, code); },
  has: (place: string, code: string): boolean => texts.get(place) === code,
};
export const scriptPlace = (tabId: string | undefined, slot: 'pre' | 'post'): string => `${tabId ?? ''}:${slot}`;
