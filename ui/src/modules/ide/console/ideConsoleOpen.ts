// Opening the Python console from the editor, ⌘K or a key: the dock tab shows at once,
// the console itself (ideConsoleState.svelte.ts) loads only when code is sent to it.
import { ide } from '../ideStore.svelte';

/** Set by the console once it has loaded: follow the open project (ideConsoleState). */
export const consoleHooks: { sync?: () => void } = {};

export const isPythonFile = (path: string | null | undefined): boolean => /\.pyw?$/i.test(path ?? '');

/** Show the console tab and, with code, run it there (a selection, or the current line). */
export function openPythonConsole(code?: string): void {
  ide.openBottomTab('console');
  if (code?.trim()) void import('./ideConsoleState.svelte').then((m) => m.idePythonConsole.run(code));
}
