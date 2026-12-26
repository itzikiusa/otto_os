// Small shared pieces of live tabs, native and streamed.

/** One page for comparison: `https://a.example` and `https://a.example/`. */
export function sameLiveUrl(a: string | undefined, b: string): boolean {
  if (a === undefined) return false;
  const norm = (u: string): string => {
    try {
      return new URL(u.trim()).href;
    } catch {
      return u.trim();
    }
  };
  return norm(a) === norm(b);
}

/** History / loading commands for the active live tab. */
export type LiveNav = 'back' | 'forward' | 'reload' | 'stop';
