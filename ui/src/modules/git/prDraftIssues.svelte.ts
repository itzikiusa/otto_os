import { api } from '../../lib/api/client';
import { getIssue, listIssueAccounts } from '../../lib/api/issues';
import { extractReferencedIssueKeys, resolveReferencedIssues, type KnownIssueRecord } from './prDraftHygiene';

// Resolve referenced GitHub (#N) and Jira (PROJ-N) issues against their trackers (OT-14.07).
export function createDraftIssueLookup(repo: () => string, text: () => string) {
  let knownIssues = $state.raw<KnownIssueRecord[]>([]);
  let unavailableIssueKeys = $state.raw<string[]>([]);
  $effect(() => {
    const keys = extractReferencedIssueKeys(text());
    const rid = repo();
    if (keys.length === 0) {
      knownIssues = [];
      unavailableIssueKeys = [];
      return;
    }
    let stale = false;
    const issueTimer = setTimeout(() => {
      void (async () => {
        const hasJira = keys.some((k) => !k.startsWith('#'));
        const jiraAccount = hasJira
          ? (await listIssueAccounts().catch(() => [])).find((a) => a.provider === 'jira' || a.provider === 'linear') ?? null
          : null;
        const resolved = await resolveReferencedIssues({
          keys,
          fetchGithubIssue: async (num) => {
            const res = await api.bg.get<{ state: string; title: string; url: string }>(
              `/repos/${encodeURIComponent(rid)}/issues/${num}`,
            );
            return res ? { state: res.state, title: res.title, url: res.url } : null;
          },
          fetchJiraIssue: jiraAccount
            ? async (key) => {
                const res = await getIssue(jiraAccount.id, key);
                return res ? { state: res.status, title: res.summary, url: res.url } : null;
              }
            : undefined,
        });
        if (stale) return;
        knownIssues = resolved.knownIssues;
        unavailableIssueKeys = resolved.unavailableKeys;
      })();
    }, 300);
    return () => {
      stale = true;
      clearTimeout(issueTimer);
    };
  });

  return {
    get knownIssues() { return knownIssues; },
    get unavailableIssueKeys() { return unavailableIssueKeys; },
  };
}
