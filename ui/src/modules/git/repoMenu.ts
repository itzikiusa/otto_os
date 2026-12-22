// A repository's menu and its actions — one menu for the landing's row (⋯ and
// right-click) and the repository's tab, so a repository whose folder is gone
// can be removed from where it is shown.
import { api } from '../../lib/api/client';
import type { GitAccount, Id, Repo } from '../../lib/api/types';
import { copyWithToast } from '../../lib/clipboard';
import { confirmer } from '../../lib/confirm.svelte';
import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
import { forgeLabel } from '../../lib/gitNextStep';
import { router } from '../../lib/router.svelte';
import { git } from '../../lib/stores/git.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { graphCache } from './graph-cache';

export interface RepoMenuHandlers {
  open(id: Id, view?: string): void;
  setAccount(r: Repo, id: Id | null): void;
  remove(r: Repo): void;
}

/** The menu's rows. `accounts` is null while they load. */
export function repoMenuItems(r: Repo, accounts: GitAccount[] | null, on: RepoMenuHandlers): MenuItem[] {
  const forge = forgeLabel(r);
  const matching = r.provider && accounts ? accounts.filter((a) => a.provider === r.provider) : [];
  return [
    { label: 'Open', icon: 'branch', action: () => on.open(r.id) },
    { label: 'Open pull requests', icon: 'pr', disabled: !forge, title: forge ? undefined : 'This repository has no supported remote', action: () => on.open(r.id, 'prs') },
    ...(r.provider
      ? [{
          label: r.git_account_id ? 'Hosting account' : `Link a ${forge ?? r.provider} account`,
          icon: 'key',
          children: [
            { label: 'No account', checked: !r.git_account_id, action: () => on.setAccount(r, null) },
            ...(accounts === null
              ? [{ label: 'Loading accounts…', disabled: true, action: () => {} } satisfies MenuItem]
              : matching.map((a): MenuItem => ({ label: a.label, checked: r.git_account_id === a.id, action: () => on.setAccount(r, a.id) }))),
          ],
        } satisfies MenuItem]
      : []),
    { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(r.path, 'Path') },
    { separator: true },
    { label: 'Remove from Otto…', icon: 'trash', danger: true, action: () => on.remove(r) },
  ];
}

/** The accounts the last menu read: the next one starts from them. */
let known: GitAccount[] | null = null;
let accountsPromise: Promise<GitAccount[] | null> | null = null;
/** Bumped on a user switch: an answer from before it is the previous user's. */
let authGen = 0;
function loadAccounts(): Promise<GitAccount[] | null> {
  if (accountsPromise) return accountsPromise;
  const p = api
    .get<GitAccount[]>('/git/accounts')
    .catch(() => null)
    .finally(() => {
      if (accountsPromise === p) accountsPromise = null;
    });
  return (accountsPromise = p);
}

function clearAccounts(): void {
  authGen++;
  known = null;
  accountsPromise = null;
}

if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', clearAccounts);

/** Open `r`'s menu through `show` at once — slow or failing `/git/accounts`
 *  never blocks it — and redraw it when the accounts turn out different. */
export function openRepoMenu(r: Repo, open: RepoMenuHandlers['open'], show: (items: MenuItem[]) => void): void {
  const on: RepoMenuHandlers = {
    open,
    setAccount: (repo, id) => void setRepoAccount(repo, id),
    remove: (repo) => void removeRepo(repo),
  };
  const drawn = known;
  show(repoMenuItems(r, drawn, on));
  if (!r.provider) return;
  const seq = ctxMenu.seq;
  const gen = authGen;
  void loadAccounts().then((list) => {
    if (!list || gen !== authGen) return;
    known = list;
    // Only this menu, still open: never one the user opened since.
    if (ctxMenu.open && ctxMenu.seq === seq && JSON.stringify(list) !== JSON.stringify(drawn)) show(repoMenuItems(r, list, on));
  });
}

/** (Re)bind a repo to a hosting account. Registration resolves the account
 *  once, so a repo added before its account existed needs this — otherwise
 *  every provider call fails with "repo has no git account". */
export async function setRepoAccount(r: Repo, accountId: Id | null): Promise<void> {
  try {
    const updated = await api.patch<Repo>(`/repos/${encodeURIComponent(r.id)}`, { git_account_id: accountId });
    await git.loadAllRepos(true);
    toasts.success(updated.git_account_id ? 'Account linked' : 'Account unlinked', r.name);
  } catch (e) {
    toastError('Couldn’t link account', e);
  }
}

const removingIds = new Set<string>();

/** Unregister a repo after asking. The folder on disk is never touched. */
export async function removeRepo(r: Repo): Promise<void> {
  if (removingIds.has(r.id)) return;
  if (!(await confirmer.ask(`Remove “${r.name}” from Otto? Its tab closes and its saved review findings are deleted. The folder and its git history on disk are not touched, so you can add it again later.`, { title: 'Remove repository', confirmLabel: 'Remove', danger: true }))) return;
  if (removingIds.has(r.id)) return;
  removingIds.add(r.id);
  try {
    await api.del(`/repos/${encodeURIComponent(r.id)}`);
    // A deep link to it would read "Repository not found" once it is gone.
    if (router.parts[0] === 'git' && router.parts[1] === r.id) router.replace('git');
    git.closeRepoTab(r.id);
    graphCache.drop(r.id);
    await git.loadAllRepos(true);
    toasts.info('Repository removed', r.name);
  } catch (e) {
    toastError('Couldn’t remove the repository', e);
  } finally {
    removingIds.delete(r.id);
  }
}
