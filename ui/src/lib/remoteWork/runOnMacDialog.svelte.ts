// Whether the IDE's "Run on another Mac…" is open, and what it starts with
// (mounted by ide/shell/IdeRunDialogs.svelte).
import { configCommand } from './runCommand';

export const runOnMacDialog = $state<{ open: boolean; folder: string; command: string }>({ open: false, folder: '', command: '' });

/** The open project, and its run configuration when that is a plain command. */
export function openRunOnMac(folder: string, config?: Parameters<typeof configCommand>[0]): void {
  runOnMacDialog.folder = folder;
  runOnMacDialog.command = configCommand(config);
  runOnMacDialog.open = true;
}
