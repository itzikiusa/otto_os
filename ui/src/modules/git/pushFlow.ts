// The toolbar's push gesture. A plain push stays confirm-free (it is the most
// routine git action), but a push the remote REJECTS — it has commits this
// branch lacks — no longer dead-ends on git's "! [rejected] … (fetch first)":
// the user picks Pull (the usual fix) or, after a deliberate rewrite (amend,
// rebase), "Force push with lease". Force is never sent without that explicit
// pick, and it is always the lease form, which the daemon refuses when the
// remote moved since it was last fetched and integrated.
import { ApiError } from '../../lib/api/client';
import { gitApi } from '../../lib/api/git';
import { git } from '../../lib/stores/git.svelte';
import { loadErrorText } from '../../lib/loadError';
import type { CommitBrief, PushOutlook, PushReq, PushTarget, RepoStatusResp } from '../../lib/api/types';
import { toasts } from '../../lib/toast.svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { runPull } from './pullFlow';
import { pushRefusal } from './push-errors';
import { runPushPreflight } from './pushPreflight';

/** What the rejection dialog resolved to — exported for tests. */
export type RejectedChoice = 'pull' | 'force' | null;

/** `• subject (author)` lines, with "…and N more" past the shown ones. */
export function commitLines(list: CommitBrief[], total: number, author = false): string {
  const more = total - list.length;
  return list.map((c) => `• ${c.subject}${author ? ` (${c.author})` : ''}`).join('\n') + (more > 0 ? `\n…and ${more} more` : '');
}

/** The Push button's tooltip with what it sends (G-194). */
export function outlookTitle(base: string, o: PushOutlook | null): string {
  return o && o.outgoing.length > 0 ? `${base}\n${commitLines(o.outgoing, o.outgoing_total)}` : base;
}

/** Ask what to do about a rejected push. Copy names the branch and the
 *  upstream so a force push says exactly what it overwrites, and which
 *  commits it drops (G-195). After Otto's own rewrite (amend of a published
 *  commit) force with lease leads: Pull would merge the old commit back. */
export async function askRejectedPush(branch: string, upstream: string | null, allowForce = true, sourceSha?: string, opts: { rewrote?: boolean; removed?: CommitBrief[]; removedTotal?: number } = {}): Promise<RejectedChoice> {
  const target = upstream ?? `origin/${branch}`;
  const lead = allowForce && opts.rewrote;
  const removed = opts.removed?.length ? `\n\nForce push removes ${opts.removedTotal ?? opts.removed.length} commit${(opts.removedTotal ?? opts.removed.length) === 1 ? '' : 's'} from ${target}:\n${commitLines(opts.removed, opts.removedTotal ?? opts.removed.length, true)}` : '';
  const pull = { label: 'Pull', value: 'pull', kind: lead ? ('normal' as const) : ('primary' as const) };
  const force = { label: 'Force push with lease', value: 'force', kind: 'danger' as const };
  const { value } = await confirmer.choose(
    (lead ? `You amended a commit that is already on ${target}. Force push with lease replaces it with your amended commit; Pull would merge the old one back in.` : `${target} has commits that ${branch} doesn’t. Pull them in first, then push again.`) + '\n\n' +
      (allowForce ? `If you rewrote ${branch} on purpose (amend, rebase, squash), force push with lease ` +
      `replaces ${target} with your local branch — commits only on the remote are dropped ` +
      `from it. The lease refuses if someone pushed since you last fetched.` +
      (sourceSha ? `\n\nSource commit: ${sourceSha.slice(0, 12)}. If the source or destination changed, refresh and confirm again.` : '') :
      'The force-push target couldn’t be verified. Refresh the repository or review its push configuration before retrying a rewrite.') +
      (allowForce ? removed : ''),
    { title: 'Push rejected', options: !allowForce ? [pull] : lead ? [force, pull] : [pull, force] },
  );
  return value === 'pull' || value === 'force' ? value : null;
}

/** Push (or publish) the current branch. Never throws — every outcome is a
 *  toast; returns true when something was pushed. The UX wrapper over
 *  `git.push`, which stores the fresh status and bumps `refsRev` itself. */
export async function runPush(
  repoId: string,
  status: Pick<RepoStatusResp, 'branch' | 'upstream'>,
  onstatus: (s: RepoStatusResp) => void,
  opts?: { forceWithLease?: boolean; target?: PushTarget; skipPreflight?: boolean; rewrote?: boolean },
): Promise<boolean> {
  const resolvedTarget =
    opts?.target ?? (await gitApi.pushTarget(repoId).catch(() => null)) ?? undefined;
  // The safety check below runs first (a force retry follows one that did) and
  // the person confirmed any findings, so the daemon need not refuse (G-009).
  const body: PushReq = { preflight_ack: true };
  if (opts?.forceWithLease) {
    body.force_with_lease = true;
    body.expected_target = resolvedTarget;
  }
  const resolvedDestBranch = resolvedTarget?.destination_ref
    ? resolvedTarget.destination_ref.replace(/^refs\/heads\//, '')
    : status.branch;
  const resolvedDestLabel = resolvedTarget
    ? `${resolvedTarget.remote}/${resolvedDestBranch}`
    : (status.upstream ?? null);
  try {
    if (!opts?.skipPreflight && typeof runPushPreflight === 'function') {
      const remote = resolvedTarget?.remote ?? (status.upstream?.includes('/') ? status.upstream.split('/')[0] : undefined);
      const gate = await runPushPreflight(repoId, {
        remote,
        branch: resolvedDestBranch,
        force: Boolean(opts?.forceWithLease),
      });
      if (!gate.ok) return false;
    }
    const s = await git.push(repoId, body);
    onstatus(s);
    toasts.success(
      opts?.forceWithLease ? 'Force pushed' : status.upstream ? 'Pushed' : 'Branch published',
      resolvedDestLabel ?? s.upstream ?? status.branch,
    );
    return true;
  } catch (e) {
    const refusal = e instanceof ApiError ? pushRefusal(e.status, e.message) : null;
    if (refusal === 'lease') {
      toasts.error(
        'Force push refused',
        'The remote branch changed since you last fetched and integrated it — nothing was overwritten. Fetch, review the new commits, then decide.',
      );
      return false;
    }
    if (refusal === 'rejected' && !opts?.forceWithLease) {
      const target = resolvedTarget ?? null;
      const canForce = target !== null && target.branch === status.branch;
      const destination = target ? `${target.remote}/${target.destination_ref.replace(/^refs\/heads\//, '')}` : status.upstream;
      const outlook = canForce ? await gitApi.pushOutlook(repoId).catch(() => null) : null;
      const choice = await askRejectedPush(status.branch, destination, canForce, target?.source_sha, { rewrote: opts?.rewrote, removed: outlook?.removed, removedTotal: outlook?.removed_total });
      if (choice === 'pull') {
        await runPull(repoId, onstatus);
        return false;
      }
      if (choice === 'force' && canForce) {
        return runPush(repoId, status, onstatus, { forceWithLease: true, target, skipPreflight: true });
      }
      return false;
    }
    toasts.error('Couldn’t push', loadErrorText(e));
    return false;
  }
}

export function formatPushTargetLabel(
  pt: PushTarget | null,
  branch: string | null | undefined,
  upstream: string | null | undefined,
  hasRemote: boolean,
): string | null {
  if (pt) return `${pt.remote}/${pt.destination_ref.replace(/^refs\/heads\//, '')}`;
  if (!branch || branch === '(detached)') return null;
  return upstream ?? (hasRemote ? `origin/${branch}` : null);
}
