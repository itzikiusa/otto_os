import { api } from '../../../lib/api/client';
import type { IdeScannedRepo, IdeScanReposResp } from '../../../lib/api/types/ide-intelligence';
import { buildDedupedBulkRepos } from './bulkRepoModel';

/** Offset counts raw entries, including files and excluded folders. Even
 * an empty response can carry a continuation. Show the first usable chunk
 * while loading, then sort and merge only once over the completed listing. */
export async function scanFolderPages(
  dir: string,
  signal: AbortSignal,
  onRoot?: (root: string) => void,
  onFirst?: (page: ReturnType<typeof buildDedupedBulkRepos>) => void,
) {
  const repos: IdeScannedRepo[] = [];
  let offset = 0;
  let root = dir;
  while (!signal.aborted) {
    const page = await api.post<IdeScanReposResp>('/ide/projects/scan-repos', {
      parent_path: root, ...(offset ? { offset } : {}),
    }, signal);
    if (signal.aborted) return;
    if (!offset) {
      root = page.parent_path || dir;
      onRoot?.(root);
    } else if (page.parent_path && page.parent_path !== root) {
      throw new Error('The folder changed during discovery. Try again.');
    }
    if (!repos.length && page.repos.length && page.next_offset != null) {
      onFirst?.(buildDedupedBulkRepos(page.repos));
    }
    repos.push(...page.repos);
    if (page.next_offset == null) return buildDedupedBulkRepos(repos);
    if (!Number.isSafeInteger(page.next_offset) || page.next_offset <= offset) {
      throw new Error('Folder scan stopped advancing. Try scanning again.');
    }
    offset = page.next_offset;
  }
}
