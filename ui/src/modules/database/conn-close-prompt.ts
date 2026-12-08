import { plural } from '../../lib/plural.ts';

export interface CloseGuardTabInfo {
  name: string;
  edits: number;
  dirtySaved: boolean;
  /** A query of this tab is still running (closing stops it). */
  running?: boolean;
}

export interface CloseGuardPrompt {
  title: string;
  body: string;
  confirmLabel: string;
}

/** "2 queries are still running — closing stops them." */
export function runningNote(running: number): string {
  return running === 1
    ? 'A query is still running — closing stops it.'
    : `${plural(running, 'query', 'queries')} are still running — closing stops them.`;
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
  const running = tabs.filter((t) => t.running).length;
  if (totalEdits === 0 && dirtySaved.length === 0) {
    return running ? { title: `Close “${connName}” while a query runs?`, body: runningNote(running), confirmLabel: 'Close & stop' } : null;
  }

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
    body: `You have ${parts.join(' and ')} that aren’t saved to the database yet. Closing discards them.${running ? ` ${runningNote(running)}` : ''}`,
    confirmLabel: 'Close & discard',
  };
}
