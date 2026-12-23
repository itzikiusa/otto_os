import { copyText, COPY_FAILED_BODY } from '../../lib/clipboard';
import { toasts } from '../../lib/toast.svelte';

// API values and snippets can be private. Name the item in the toast without
// echoing any of its contents, even for a short value.
export async function copyApiText(text: string, what: string, note?: string): Promise<void> {
  if (await copyText(text)) toasts.success(`Copied ${what}`, note);
  else toasts.error('Couldn’t copy', COPY_FAILED_BODY);
}
