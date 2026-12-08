// Outward links built from a repo's remote URL (G-173, G-174): a commit page
// and `#123` issue references, for GitHub, GitLab (incl. nested groups and
// self-hosted hosts named gitlab.*) and Bitbucket Cloud. Null when the remote
// isn't a forge we can address (e.g. Bitbucket Server).
import type { GitProviderKind } from '../../lib/api/types';

interface Forge { kind: GitProviderKind; base: string }

export function forgeOf(remoteUrl: string | null | undefined, forge?: string | null): Forge | null {
  const m = /^(?:[a-z+]+:\/\/)?(?:[^@/]+@)?([^/:]+)(?::\d+)?[:/](.+?)(?:\.git)?\/?$/i.exec((remoteUrl ?? '').trim());
  if (!m) return null;
  const [, host, path] = m;
  const h = host.toLowerCase();
  const kind: GitProviderKind | null =
    forge === 'github' || forge === 'gitlab' || forge === 'bitbucket' ? forge
      : h.includes('github') ? 'github' : h.includes('gitlab') ? 'gitlab' : h === 'bitbucket.org' ? 'bitbucket' : null;
  return kind && path.includes('/') ? { kind, base: `https://${host}/${path}` } : null;
}

export function commitWebUrl(f: Forge | null, sha: string): string | null {
  if (!f) return null;
  return `${f.base}${{ github: '/commit/', gitlab: '/-/commit/', bitbucket: '/commits/' }[f.kind]}${sha}`;
}

export function forgeLabel(f: Forge): string {
  return { github: 'GitHub', gitlab: 'GitLab', bitbucket: 'Bitbucket' }[f.kind];
}

/** Split a commit subject into text and `#N` issue links. A `#N` inside a
 *  `code span`, a URL or a word (`a#1`) stays text. */
export function linkIssues(text: string, f: Forge | null): { text: string; href?: string }[] {
  if (!f) return [{ text }];
  const issues = f.kind === 'gitlab' ? '/-/issues/' : '/issues/';
  const out: { text: string; href?: string }[] = [];
  let last = 0;
  for (const m of text.matchAll(/`[^`]*`|\bhttps?:\/\/\S+|(?<![\w/#])#(\d+)\b/g)) {
    if (!m[1]) continue;
    if (m.index > last) out.push({ text: text.slice(last, m.index) });
    out.push({ text: m[0], href: `${f.base}${issues}${m[1]}` });
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push({ text: text.slice(last) });
  return out;
}
