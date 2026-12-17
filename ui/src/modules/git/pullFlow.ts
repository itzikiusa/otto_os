// The one pull gesture, shared by the toolbar, the branch bar and the graph's
// `Pull <branch>` menu entries. Pulling is now a DELIBERATE action everywhere —
// a branch switch never pulls — so its reporting (conflicted merge, dirty-tree
// retry, ff-only refusal) must read identically from all three call sites.
import { api, isDirtyGitRefusal } from '../../lib/api/client';
import { gitApi } from '../../lib/api/git';
import { lsGet, lsSet } from '../../lib/storage';
import { plural } from '../../lib/plural';
import { git } from '../../lib/stores/git.svelte';
import { loadErrorText } from '../../lib/loadError';
import type { CommitBrief, PullMode, PullModeResp, PullResp, RepoStatusResp } from '../../lib/api/types';
import { toasts } from '../../lib/toast.svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { pullReport } from '../../lib/api/git';

/** Apply a pull response: propagate the status, then say what happened.
 *  A pull whose merge conflicted comes back 200 with unmerged paths (the daemon
 *  leaves the merge in progress) — that is not a failure, it needs the
 *  resolver, and RepoView raises the banner off the same status. */
export function reportPull(r: PullResp, onstatus: (s: RepoStatusResp) => void): void {
  onstatus(r.status);
  const m = pullReport(r);
  toasts[m.tone](m.title, m.body);
}

/** `• subject (author)` lines, with "…and N more" past the shown ones. */
export function commitLines(list: CommitBrief[], total: number, author = false): string {
  const more = total - list.length;
  return list.map((c) => `• ${c.subject}${author ? ` (${c.author})` : ''}`).join('\n') + (more > 0 ? `\n…and ${more} more` : '');
}

/** A diverged branch with no `pull.rebase` / `pull.ff` asks once — merge or
 *  rebase, with the incoming subjects — and keeps the answer per repo (G-197).
 *  undefined: no question (fast-forward, configured, older daemon); null: canceled. */
export async function divergedChoice(repoId: string): Promise<PullMode | undefined | null> {
  const s = git.statusById[repoId];
  if (!s?.upstream || !(s.ahead > 0 && s.behind > 0)) return undefined;
  const kept = lsGet(`otto.git.pullChoice:${repoId}`);
  if (kept === 'merge' || kept === 'rebase') return kept;
  const cfg = await api.get<PullModeResp>(`/repos/${encodeURIComponent(repoId)}/pull-mode`).catch(() => null);
  if (cfg?.configured !== false) return undefined;
  const o = await gitApi.pushOutlook(repoId).catch(() => null);
  const { value } = await confirmer.choose(
    `${plural(s.behind, 'commit')} arrived on ${s.upstream}, and ${s.branch} has ${plural(s.ahead, 'commit')} it doesn’t.` +
      (o?.removed.length ? `\n\n${commitLines(o.removed, o.removed_total, true)}` : '') +
      '\n\nOtto remembers your answer for this repository; Pull’s menu picks another mode once.',
    { title: 'Branches diverged', options: [{ label: 'Merge', value: 'merge', kind: 'primary' }, { label: 'Rebase mine on top', value: 'rebase' }] },
  );
  if (value !== 'merge' && value !== 'rebase') return null;
  lsSet(`otto.git.pullChoice:${repoId}`, value);
  return value;
}

/** `git pull` for `repoId`: POSTs `/pull`, offers "Stash, pull & restore" on a
 *  dirty-tree 409 and retries with `auto_stash:true`, and turns an `ff_only`
 *  refusal into an actionable toast instead of git's bare line. Never throws —
 *  every outcome is reported through a toast. */
export async function runPull(
  repoId: string,
  onstatus: (s: RepoStatusResp) => void,
  opts?: { mode?: PullMode; autoStash?: boolean },
): Promise<void> {
  try {
    const mode = opts?.mode ?? (await divergedChoice(repoId));
    if (mode === null) return;
    // `git.pull` stores the status and bumps `refsRev` (the store's
    // post-mutation contract); `onstatus` lets the caller follow along.
    reportPull(await git.pull(repoId, opts?.autoStash ?? false, mode), onstatus);
  } catch (e) {
    const msg = loadErrorText(e);
    // `ff_only` on a diverged branch is a 409 the user can act on — say which
    // actions actually resolve it.
    if (/not possible to fast-forward/i.test(msg)) {
      toasts.error(
        'Pull failed',
        'Not possible to fast-forward — pull with merge or rebase, or push first.',
      );
      return;
    }
    // Dirty-tree refusal (409) → offer the stash → pull → restore retry instead
    // of dead-ending on git's message.
    if (isDirtyGitRefusal(e) && !opts?.autoStash) {
      const ok = await confirmer.ask(
        'Your uncommitted changes are in the way of the pull. Stash them, pull, then restore them?',
        { title: 'Stash, pull & restore', confirmLabel: 'Stash & pull', danger: false },
      );
      if (ok) await runPull(repoId, onstatus, { ...opts, autoStash: true });
      return;
    }
    toasts.error('Couldn’t pull', msg);
  }
}
