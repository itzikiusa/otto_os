// Partition existing sessions for SplitPickerPane so sessions already open in
// another visible leaf are never mislabeled as independent (OT-05.33).
import type { Session } from '../../lib/api/types';
import { isPickerRef, type Leaf } from '../../lib/stores/splitLayout.ts';

export interface SplitPickerChoices {
  /** Existing sessions not currently displayed in any other split leaf. */
  independent: Session[];
  /** Existing sessions already displayed in another split leaf (excluding sourceId,
   *  which has its own dedicated "Mirror current view" action). Opening one creates
   *  an explicit mirror sharing that live PTY. */
  otherMirrors: Session[];
}

export function classifySplitPickerChoices(
  sessions: readonly Session[],
  leaves: readonly Leaf[],
  paneKey: string,
  sourceId: string | null,
): SplitPickerChoices {
  const visibleOtherIds = new Set<string>();
  for (const leaf of leaves) {
    if (leaf.key === paneKey || isPickerRef(leaf.ref)) continue;
    visibleOtherIds.add(leaf.ref.id);
  }
  const independent: Session[] = [];
  const otherMirrors: Session[] = [];
  for (const s of sessions) {
    if (s.archived || s.id === sourceId) continue;
    if (visibleOtherIds.has(s.id)) otherMirrors.push(s);
    else independent.push(s);
  }
  return { independent, otherMirrors };
}

export function pickerChoiceTitle(title: string, kind: 'independent' | 'mirror'): string {
  return kind === 'mirror'
    ? `Mirror ${title} in this pane (shares live PTY with existing pane)`
    : `Open ${title} in this pane (independent session)`;
}
