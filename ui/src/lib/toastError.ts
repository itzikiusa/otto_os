// The one way a failed ACTION is toasted: a "Couldn’t <verb> <object>" title
// as given, the human cause (loadErrorText) as the body — never the raw
// exception, never "Unknown error". Failed LOADS render inline via LoadState.
import { toasts } from './toast.svelte';
import { loadErrorText } from './loadError';

// A dismissed workspace request may be retried from either the guide or
// the workspace menu, possibly with a corrected display name.
export function workspaceCreationScope(owner: string | undefined, path: string): string {
  return JSON.stringify(['create-workspace', owner, path.trim()]);
}

export function toastError(title: string, e: unknown, scope?: string): number {
  return toasts.error(title, loadErrorText(e), scope);
}
