// Canonical roots are indexed by server language, connection and directory.
export const canonicalModuleRootByDir = new Map<string, string>();

export function parentDirOf(absPath: string): string {
  const clean = absPath.replace(/\\/g, '/').replace(/\/+$/, '');
  const idx = clean.lastIndexOf('/');
  return idx > 0 ? clean.slice(0, idx) : '/';
}

export function recordCanonicalModuleRoot(
  serverLang: string,
  connKey: string,
  fileDir: string,
  canonRoot: string,
): void {
  const normCanon = canonRoot.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
  let cur = fileDir.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
  for (let depth = 0; depth < 32; depth++) {
    canonicalModuleRootByDir.set(`${serverLang}::${connKey}::${cur}`, normCanon);
    if (cur === normCanon || !cur.startsWith(`${normCanon}/`)) break;
    const next = parentDirOf(cur);
    if (next === cur) break;
    cur = next;
  }
}
