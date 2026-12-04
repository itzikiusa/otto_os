import { plural } from '../../lib/plural.ts';

export interface CloseGuardTabInfo {
  name: string;
  edits: number;
  dirtySaved: boolean;
}

export interface CloseGuardPrompt {
  title: string;
  body: string;
}

export function buildCloseConnPrompt(
  connName: string,
  tabs: readonly CloseGuardTabInfo[],
): CloseGuardPrompt | null {
  let totalEdits = 0;
  const editLabels: string[] = [];
  const dirtySaved: string[] = [];
  for (const t of tabs) {
    if (t.edits > 0) {
      totalEdits += t.edits;
      editLabels.push(`${t.name || 'Query'} (${plural(t.edits, 'edit')})`);
    }
    if (t.dirtySaved) {
      dirtySaved.push(t.name || 'Saved query');
    }
  }
  if (totalEdits === 0 && dirtySaved.length === 0) return null;

  const parts: string[] = [];
  if (totalEdits > 0) {
    parts.push(`${plural(totalEdits, 'un-applied cell edit')} in ${editLabels.join(', ')}`);
  }
  if (dirtySaved.length > 0) {
    parts.push(
      dirtySaved.length === 1
        ? `unsaved changes to “${dirtySaved[0]}”`
        : `unsaved changes to ${plural(dirtySaved.length, 'saved query', 'saved queries')}`,
    );
  }
  return {
    title: `Close “${connName}” with unsaved changes?`,
    body: `You have ${parts.join(' and ')} that aren’t saved to the database yet. Closing discards them.`,
  };
}
