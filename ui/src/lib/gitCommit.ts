// POST /commit with the two refusals a person can answer on the spot:
// "Commit anyway" past a potential secret in the staged changes (G-007,
// otto-git `refuse_staged_secrets`) and a missing commit identity (G-140).
// No top-level imports: `node --test` imports the pure checks directly.
import type { CommitConfig } from './api/types';

const errText = (err: unknown): string => String((err as { message?: unknown } | null)?.message ?? '');

/** True for the daemon's staged-secret refusal: the person may commit anyway. */
export function isCommitSecretRefusal(err: unknown): boolean {
  return (err as { status?: unknown } | null)?.status === 409 && errText(err).includes('commit refused:');
}

/** True when git could not tell who is committing. */
export function isIdentityMissing(err: unknown): boolean {
  return /Author identity unknown|tell me who you are|unable to auto-detect email/i.test(errText(err));
}

/** `Name <email>` → its parts, or null. */
export function parseIdentity(text: string): { user_name: string; user_email: string } | null {
  const m = /^\s*([^<>]+?)\s*<\s*([^<>\s]+@[^<>\s]+)\s*>\s*$/.exec(text);
  return m ? { user_name: m[1], user_email: m[2] } : null;
}

/** Ask who commits in this repository and save it there; null when dismissed. */
export async function askIdentity(repoId: string, cfg?: CommitConfig | null): Promise<CommitConfig | null> {
  const [{ confirmer }, { api }] = await Promise.all([
    import('./confirm.svelte'),
    import('./api/client'),
  ]);
  const now = cfg?.user_email ? `${cfg.user_name ?? ''} <${cfg.user_email}>` : '';
  const text = await confirmer.promptText('Commits in this repository are recorded with this name and email.', {
    title: 'Commit identity', placeholder: 'Ada Lovelace <ada@example.com>', initial: now, confirmLabel: 'Save',
    validate: (v) => (parseIdentity(v) ? null : 'Write it as Name <email>'),
  });
  const id = text == null ? null : parseIdentity(text);
  return id ? api.put<CommitConfig>(`/repos/${repoId}/commit-config`, id) : null;
}

/** A declined prompt leaves the staged files and draft ready for another attempt. */
export class CommitCanceled extends Error {
  constructor() { super('Commit canceled'); }
}

export async function postCommit(repoId: string, body: object): Promise<{ sha: string }> {
  const { api } = await import('./api/client');
  const post = (b: object) => api.post<{ sha: string }>(`/repos/${repoId}/commit`, b);
  try {
    return await post(body);
  } catch (e) {
    if (isIdentityMissing(e)) {
      if (!(await askIdentity(repoId))) throw new CommitCanceled();
      return postCommit(repoId, body);
    }
    if (!isCommitSecretRefusal(e)) throw e;
    const { confirmer } = await import('./confirm.svelte');
    const large = errText(e).includes('commit refused: staged patch exceeds 128 MiB');
    const message = large ? 'The staged patch is larger than 128 MiB. Otto couldn’t finish checking its contents. Review the staged files before committing.' : errText(e);
    const anyway = await confirmer.ask(message, {
      title: large ? 'Large commit · check incomplete' : 'Possible secret in the staged changes', confirmLabel: 'Commit anyway', danger: true,
    });
    if (!anyway) throw new CommitCanceled();
    return post({ ...body, allow_secrets: true });
  }
}
