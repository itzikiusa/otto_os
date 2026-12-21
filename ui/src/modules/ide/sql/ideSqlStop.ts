// What the IDE SQL dock says after Stop, mirroring the Database Explorer's
// `sendQueryCancel` (lib/stores/database/queryCancel.ts): only `cancelled` means the
// database stopped the work; anything else says plainly that it may still be running.

export type SqlStopPhase = 'idle' | 'stopping' | 'done';
/** The cancel's outcome: a server status, or `failed` when the cancel request itself failed. */
export type SqlStopOutcome = 'cancelled' | 'aborted' | 'not_running' | 'not_stoppable' | 'failed';

export interface SqlStopNote { tone: 'info' | 'warn'; text: string }

export function sqlStopNote(outcome: SqlStopOutcome | undefined, reason?: string): SqlStopNote {
  switch (outcome) {
    case 'aborted':
      return { tone: 'warn', text: 'Stopped in Otto. A statement already sent may still finish on the server.' };
    case 'not_stoppable':
      return { tone: 'warn', text: 'The query is still running: this engine cannot cancel it, so it runs until it finishes or times out.' };
    case 'not_running':
      return { tone: 'info', text: 'The query had already finished.' };
    case 'failed':
      return { tone: 'warn', text: `Couldn’t stop the query${reason ? ` (${reason})` : ''}. It may still be running on the server.` };
    default:
      return { tone: 'info', text: 'Query stopped.' };
  }
}
