// POST /commit, and "Commit anyway" when the daemon refuses because the staged
// changes hold a potential secret (G-007, otto-git `refuse_staged_secrets`).
// No top-level imports: `node --test` imports the pure check directly.

/** True for the daemon's staged-secret refusal: the person may commit anyway. */
export function isCommitSecretRefusal(err: unknown): boolean {
  const e = err as { status?: unknown; message?: unknown } | null;
  return e?.status === 409 && String(e.message).includes('commit refused:');
}

export async function postCommit(repoId: string, body: object): Promise<{ sha: string }> {
  const { api } = await import('./api/client');
  try {
    return await api.post<{ sha: string }>(`/repos/${repoId}/commit`, body);
  } catch (e) {
    if (!isCommitSecretRefusal(e)) throw e;
    const { confirmer } = await import('./confirm.svelte');
    const anyway = await confirmer.ask(String((e as Error).message), {
      title: 'Possible secret in the staged changes', confirmLabel: 'Commit anyway', danger: true,
    });
    if (!anyway) throw e;
    return api.post<{ sha: string }>(`/repos/${repoId}/commit`, { ...body, allow_secrets: true });
  }
}
