type PullRequest = { repoId: string; number: number };
type Story = { storyId: string };
type Build = { controller: string; job: string; number: number };
export type ReportBacklinkTarget = PullRequest | Story | Build;

type StoryRef = {
  id: string; workspace_id: string; source_kind: string; account_id: string; source_key: string;
};

/** Jira keys are local to an account. Never guess between duplicate imports. */
export function linkedStoryId(
  stories: readonly StoryRef[], workspace: string, account: string, key: string,
): string | null {
  const matches = stories.filter(s => s.workspace_id === workspace && s.source_kind === 'jira'
    && s.account_id === account && s.source_key === key);
  const id = matches.length === 1 && matches[0].id;
  return id && /^[\w-]+$/.test(id) && id !== 'design' && id !== 'learnings' ? id : null;
}

/** True when the route props match the remembered linked pull request. */
export function matchesReportBacklink(
  target: ReportBacklinkTarget | null,
  repoId: string | null,
  number: string | undefined,
): boolean {
  const num = number?.split('?')[0];
  return !!target && 'repoId' in target && target.repoId === repoId && String(target.number) === num;
}

/** Product keeps the selected story in its URL. CI's URL alone names no build. */
export function isReportBacklinkRoute(
  parts: readonly string[],
  target: ReportBacklinkTarget,
  active?: ReportBacklinkTarget | null,
): boolean {
  if ('storyId' in target) return parts.length === 2 && parts[0] === 'product' && parts[1] === target.storyId;
  if ('controller' in target) {
    return parts.length === 1 && parts[0] === 'ci' && !!active && 'controller' in active
      && active.controller === target.controller && active.job === target.job && active.number === target.number;
  }
  return parts[0] === 'git' && parts[2] === 'pr'
    && matchesReportBacklink(target, parts[1], parts[3]);
}

/** Keep only through the initial navigation and the exact destination's lifetime. */
export function stepReportBacklink(
  parts: readonly string[],
  target: ReportBacklinkTarget,
  entered: boolean,
  active?: ReportBacklinkTarget | null,
): 'entered' | 'keep' | 'clear' {
  if (isReportBacklinkRoute(parts, target, active)) return 'entered';
  // The Jenkins console registers its selected build after its async first load.
  if (!entered && 'controller' in target && parts.length === 1 && parts[0] === 'ci' && !active) return 'keep';
  // Git consumes a valid deep link into its tab strip and replaces the URL
  // with #/git. Keep the shortcut only while that exact PR is in front.
  if (entered && parts.length === 1 && parts[0] === 'git' && 'repoId' in target
    && active && 'repoId' in active && active.repoId === target.repoId && active.number === target.number) return 'keep';
  if (!entered && parts[0] === 'ide' && parts[1] === 'security') return 'keep';
  return 'clear';
}
