import type { Repo } from '../src/lib/api/types';

// Pure data, shared by the browser and the Node ranking benchmark. No real
// repo names, paths or remote metadata. The final row is the only rare hit.
export const searchWorkspace = 'catalog-demo';
export const commonTerm = 'catalog';
export const rareTerm = 'quartzfacet';
export const missedTerm = 'catalog-batch-99999999z';

export function catalogRepos(size: number): Repo[] {
  const areas = ['batch', 'release', 'layout', 'content', 'accounts', 'shared-tools', 'mobile', 'desktop'];
  return Array.from({ length: size }, (_, i) => {
    const area = areas[(i * 31) % areas.length];
    const name = 'catalog-' + area + '-' + (i === size - 1 ? rareTerm : String(i).padStart(6, '0'));
    return { id: 'sample-' + i, workspace_id: searchWorkspace, name, path: '/Example/' + area + '/' + name,
      remote_url: null, provider: null, git_account_id: null, created_at: '2026-01-01T00:00:00Z' };
  });
}
