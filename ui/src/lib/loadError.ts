// The one way a failed LIST/PAGE load is described to a person (content.md §4):
// a human cause, never the raw exception as the headline. Load failures render
// INLINE through `LoadState` (with Retry) — a toast is for failed *actions* only,
// and a swallowed load error must never fall through to a "No X yet" empty state.
//
// Pure + dependency-free on purpose (duck-types `ApiError`), so it is unit-tested
// without the fetch client.

interface StatusError {
  status: number;
  message?: string;
}

function isStatusError(e: unknown): e is StatusError {
  return typeof e === 'object' && e !== null && typeof (e as { status?: unknown }).status === 'number';
}

/** Secondary detail line for "Couldn’t load X" — the cause, in the user's terms. */
export function loadErrorText(e: unknown): string {
  if (isStatusError(e)) {
    if (e.status === 401) return 'Your session expired. Sign in again, then retry.';
    // A 403 often carries the precise refusal ("function sleep() isn't…",
    // "read-only connection …") — that is the actionable part, so show it.
    if (e.status === 403) {
      const why = (e.message ?? '').replace(/^forbidden:\s*/i, '').trim();
      return why && why.toLowerCase() !== 'forbidden' ? `You don’t have access to this: ${why}` : 'You don’t have access to this.';
    }
    if (e.status === 404) return 'It no longer exists, or this daemon doesn’t serve it.';
    // A size limit's sentence is the cause ("This conversation is too large…").
    if (e.status === 413) return (e.message ?? '').replace(/^payload too large:\s*/i, '') || 'It is too large to show here.';
    // The daemon's error kind ("upstream: …", "conflict: …") is not part of the sentence.
    const msg = (e.message ?? '').replace(/^(upstream|conflict|invalid):\s*/i, '');
    return msg || `The daemon answered ${e.status}.`;
  }
  // `fetch` rejects with a TypeError when the daemon is unreachable.
  if (e instanceof TypeError) return 'Otto can’t reach the daemon.';
  if (e instanceof Error) return e.message || 'Something went wrong.';
  const s = String(e ?? '');
  return s && s !== 'undefined' ? s : 'Something went wrong.';
}

/**
 * `loadErrorText` for surfaces that front a cloud CLI (kubectl, aws): the
 * daemon maps the PROVIDER's own refusal ("cluster RBAC: pods is forbidden…",
 * "AccessDenied …") to a 403, and that text — which verb, which resource — is
 * the actionable part. Keep it on a 403; every other case reads as
 * `loadErrorText` (no raw "Load failed", the 401 sign-in line…).
 */
export function providerErrorText(e: unknown): string {
  if (isStatusError(e) && e.status === 403 && e.message) return e.message;
  return loadErrorText(e);
}
