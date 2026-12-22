// A row open in an inline editor while its list refreshes by itself. The form
// lives inside the row, so a row deleted in another window must stay on screen
// until the person is done with the text they typed.

/** What happened to the saved row behind an open form. */
export type SavedChange = 'changed' | 'deleted' | null;

/** `rows`, plus the `held` rows no longer among them — each back at the place
 *  it had (`before` is the list as it was last shown). */
export function withHeld<T extends { id: string }>(rows: readonly T[], held: readonly T[], before: readonly T[]): T[] {
  const out = [...rows];
  for (const row of held) {
    if (out.some((r) => r.id === row.id)) continue;
    const was = before.findIndex((r) => r.id === row.id);
    let at = was < 0 ? out.length : 0;
    for (let i = was - 1; i >= 0; i--) {
      const j = out.findIndex((r) => r.id === before[i].id);
      if (j >= 0) { at = j + 1; break; }
    }
    out.splice(at, 0, row);
  }
  return out;
}

/** Compare the row a form was opened from with the list now. `text` picks what
 *  the form edits, so a change to another field raises no notice. */
export function savedChange<T extends { id: string }>(rows: readonly T[], base: T | null, text: (row: T) => string): SavedChange {
  if (!base) return null;
  const now = rows.find((r) => r.id === base.id);
  if (!now) return 'deleted';
  return text(now) === text(base) ? null : 'changed';
}

/** The previous value when the re-read brought the same data, so nothing that
 *  depends on it runs again. */
export function keepSame<T>(before: T, next: T): T {
  return JSON.stringify(before) === JSON.stringify(next) ? before : next;
}
