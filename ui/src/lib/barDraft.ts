// Drafts stay in this tab. A denied or full sessionStorage still leaves the
// current document's copy recoverable across bar unmounts and space changes.
const drafts = new Map<string, string>();

export function draftKey(user: string | undefined, workspace: string | null, space: number): string {
  return user ? 'otto.bar.draft.' + JSON.stringify([user, workspace, space]) : '';
}

export function readBarDraft(key: string): string {
  if (!key) return '';
  if (drafts.has(key)) return drafts.get(key)!;
  try { return sessionStorage.getItem(key) ?? ''; } catch { return ''; }
}

export function saveBarDraft(key: string, text: string): boolean {
  if (!key) return true;
  drafts.set(key, text);
  try {
    if (text) sessionStorage.setItem(key, text);
    else sessionStorage.removeItem(key);
    return true;
  } catch { return false; }
}
