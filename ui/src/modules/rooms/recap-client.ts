import {getToken, laneFetch} from '../../lib/api/client';
/** Owner-only archive transport. Never use room credentials for these endpoints. */
export async function recapRequest<T>(path: string, body?: unknown, signal?: AbortSignal, method = body === undefined ? 'GET' : 'POST'): Promise<T> {
  const token = getToken();
  if (!token) throw new Error('Sign in as the room owner to access recaps.');
  const controller = new AbortController();
  const abort = () => controller.abort();
  if (signal?.aborted) controller.abort();
  signal?.addEventListener('abort', abort, {once: true});
  const timer = setTimeout(abort, 20000);
  try {
  const response = await laneFetch('long', path, {method, signal: controller.signal, headers: {Authorization: `Bearer ${token}`, ...(body === undefined ? {} : {'Content-Type': 'application/json'})}, body: body === undefined ? undefined : JSON.stringify(body)});
  if (!response.ok) { const problem = await response.json().catch(() => ({})) as {message?: string}; throw new Error(problem.message ?? 'The recap request failed. Try again.'); }
  if (response.status === 204) return undefined as T;
  return await response.json() as T;
  } finally { clearTimeout(timer); signal?.removeEventListener('abort', abort); }
}
export async function recapBlob(path: string, signal?: AbortSignal): Promise<Blob> {
  const token = getToken(); if (!token) throw new Error('Sign in as the room owner to access recaps.');
  const response = await laneFetch('long', path, {signal, headers: {Authorization: `Bearer ${token}`}});
  if (!response.ok) throw new Error('Couldn’t load the recap file. Try again.');
  return response.blob();
}
export async function recapExportStream(
  path: string,
  suggestedName: string,
  signal?: AbortSignal,
): Promise<{ cancelled: boolean; revokeUrl?: string }> {
  const token = getToken(); if (!token) throw new Error('Sign in as the room owner to access recaps.');
  const response = await laneFetch('long', path, {signal, headers: {Authorization: `Bearer ${token}`}});
  if (!response.ok) throw new Error('Couldn’t export the recap timeline. Try again.');
  const win = window as unknown as {
    showSaveFilePicker?: (opts: unknown) => Promise<{ createWritable: () => Promise<WritableStream<Uint8Array>> }>;
  };
  if (response.body && typeof win.showSaveFilePicker === 'function') {
    try {
      const handle = await win.showSaveFilePicker({
        suggestedName,
        types: [{ description: 'JSON Lines timeline', accept: { 'application/x-ndjson': ['.jsonl'] } }],
      });
      const writable = await handle.createWritable();
      await response.body.pipeTo(writable, { signal });
      return { cancelled: false };
    } catch (e) {
      if (e instanceof Error && e.name === 'AbortError') {
        void response.body.cancel().catch(() => {});
        return { cancelled: true };
      }
      throw e;
    }
  }
  const blob = await response.blob();
  const url = URL.createObjectURL(blob);
  try {
    const link = document.createElement('a');
    link.href = url;
    link.download = suggestedName;
    link.click();
    return { cancelled: false, revokeUrl: url };
  } catch (e) {
    URL.revokeObjectURL(url);
    throw e;
  }
}
