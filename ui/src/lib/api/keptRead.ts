// A read the daemon may answer from its saved copy of a remote (Jenkins):
// only one that asks (`kept=1`) gets it, at once with `X-Otto-Refreshing: 1`
// while the daemon asks the remote behind it; the same read with `fresh=1`
// waits for that answer (docs/contracts/api.md "Jenkins console", saved copies).
import { api, rawRequest } from './client';

/** GET `path`. When the answer is a saved copy, `onRefresh` gets the fresh
 *  one (a promise; it rejects when the remote fails, the copy stays). */
export async function getKept<T>(path: string, onRefresh: (fresh: Promise<T>) => void, signal?: AbortSignal): Promise<T> {
  const sep = path.includes('?') ? '&' : '?';
  const resp = await rawRequest('int', `${path}${sep}kept=1`, { signal, accept: 'application/json' });
  const data = (await resp.json()) as T;
  if (resp.headers.get('x-otto-refreshing') === '1') {
    onRefresh(api.get<T>(`${path}${sep}fresh=1`, signal));
  }
  return data;
}
