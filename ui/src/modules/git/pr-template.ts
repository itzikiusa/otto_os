import type { RepoFileAtRevResp } from '../../lib/api/types';

// G-348: a new PR starts from the repository's own template. GitHub looks in
// .github/, the root, then docs/; GitLab in .gitlab/merge_request_templates/.
const GITHUB = ['.github', '', 'docs'].flatMap((d) =>
  ['pull_request_template.md', 'PULL_REQUEST_TEMPLATE.md'].map((f) => (d ? `${d}/${f}` : f)),
);
const GITLAB = ['.gitlab/merge_request_templates/Default.md', '.gitlab/merge_request_templates/default.md'];
const MAX_BYTES = 64 * 1024;

/** Template paths in the forge's own lookup order (GitLab's first on GitLab). */
export function prTemplatePaths(provider?: string | null): string[] {
  return provider === 'gitlab' ? [...GITLAB, ...GITHUB] : [...GITHUB, ...GITLAB];
}

/** The first text template at `rev` (≤ 64 KiB), or '' when there is none. */
export async function loadPrTemplate(
  get: (url: string) => Promise<RepoFileAtRevResp>,
  repoId: string,
  rev: string,
  provider?: string | null,
): Promise<string> {
  for (const p of prTemplatePaths(provider)) {
    const url = `/repos/${repoId}/file?path=${encodeURIComponent(p)}&rev=${encodeURIComponent(rev)}`;
    const f = await get(url).catch(() => null);
    if (f?.exists && !f.binary && !f.truncated && f.content && new Blob([f.content]).size <= MAX_BYTES) return f.content;
  }
  return '';
}
