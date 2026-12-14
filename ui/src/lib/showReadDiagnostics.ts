import type { ReadIssue } from './readIssue';
import { readDiagnostics } from './readDiagnostics';
import { confirmer } from './confirm.svelte';
import { copyWithToast } from './clipboard';

export async function showReadDiagnostics(issue: ReadIssue, stale: boolean): Promise<void> {
  if (confirmer.open) return;
  const preview = readDiagnostics(issue, stale);
  const copy = await confirmer.ask(`Only the following fields will go to your clipboard.\n\n${preview}`, {
    title: 'Review diagnostics', confirmLabel: 'Copy', cancelLabel: 'Close',
  });
  if (copy) await copyWithToast(preview, 'diagnostics');
}
