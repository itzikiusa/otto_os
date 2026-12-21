// The GitHub Actions actions that need no form of their own: Re-run (all,
// failed, one job — "Enable debug logging" off unless ticked) and Cancel.
// Each confirms what it does, on which run and repository, and who it is
// sent as and who sees it; nothing is sent when declined. Run workflow and
// Review deployments have their own dialogs (GhaDispatchModal,
// GhaReviewDialog) and send through `sendGhaAction` too.
import { confirmer } from '../../../lib/confirm.svelte';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { ghaApi } from '../../../lib/api/gha';
import type { GhaActionReq, GhaActionResult, GhaConnection, GhaJob, GhaRun } from '../../../lib/api/types';
import { evaluateRerunGuard, type RunRerunAdvisory } from '../ciAnalysisModel';

export const runLabel = (r: Pick<GhaRun, 'name' | 'run_number'>): string => `${r.name} #${r.run_number}`;
export const sentAs = (c: Pick<GhaConnection, 'account_login'>): string => `Sent to GitHub as ${c.account_login}; everyone who can see the repository sees it.`;

/** Send one action; a toast tells how it went. null when GitHub (or the daemon) refused. */
export async function sendGhaAction(conn: GhaConnection, body: GhaActionReq, done: string, failed: string): Promise<GhaActionResult | null> {
  try {
    const res = await ghaApi.action(conn.id, body);
    toasts.success(done, res.message || `${body.repo} · as ${conn.account_login}`);
    return res;
  } catch (e) {
    toastError(failed, e);
    return null;
  }
}

/** Re-run: all jobs, the failed ones, or `job`. Surfaces deterministic-failure warnings when history suppresses blind reruns (OT-25.02). */
export async function runRerun(
  conn: GhaConnection,
  run: GhaRun,
  failed: boolean,
  job: GhaJob | undefined,
  current: () => boolean,
  advisory?: RunRerunAdvisory | null,
): Promise<GhaActionResult | null> {
  const guard = evaluateRerunGuard(advisory);
  const options = [
    ...(job ? [{ label: `This job: ${job.name}`, value: 'rerun_job', kind: 'normal' as const }] : []),
    ...(failed ? [{ label: 'Failed jobs (and the jobs that need them)', value: 'rerun_failed', kind: 'normal' as const }] : []),
    { label: 'All jobs', value: 'rerun', kind: 'normal' as const },
  ];
  const baseBody = `A new attempt of ${runLabel(run)} in ${run.repo}, on the same commit (${run.head_sha.slice(0, 8)}). ${sentAs(conn)}`;
  const body = guard.warning ? `${guard.warning}\n\n${baseBody}` : baseBody;
  const { value, remember: debug } = await confirmer.choose(body, {
    title: guard.suppressed ? 'Re-run deterministic failure?' : 'Re-run',
    options,
    checkboxLabel: 'Enable debug logging',
  });
  if (!value || !current()) return null;
  const action = value as 'rerun' | 'rerun_failed' | 'rerun_job';
  return sendGhaAction(conn, { action, repo: run.repo, run_id: run.id, job_id: action === 'rerun_job' ? job?.id : undefined, debug, confirm_name: run.name }, 'Re-run sent', 'Couldn’t re-run');
}

/** Scoped rerun of one confirmed intermittent flaky job (OT-25.02). */
export async function runScopedJobRerun(
  conn: GhaConnection,
  run: GhaRun,
  job: GhaJob,
  current: () => boolean,
): Promise<GhaActionResult | null> {
  const ok = await confirmer.ask(
    `Rerun only “${job.name}” on commit ${run.head_sha.slice(0, 8)} in ${run.repo}. ${sentAs(conn)}`,
    { title: 'Rerun flaky job?', confirmLabel: 'Rerun job', cancelLabel: 'Cancel' },
  );
  if (!ok || !current()) return null;
  return sendGhaAction(
    conn,
    { action: 'rerun_job', repo: run.repo, run_id: run.id, job_id: job.id, debug: false, confirm_name: run.name },
    'Scoped re-run sent',
    'Couldn’t re-run job',
  );
}

export async function runCancel(conn: GhaConnection, run: GhaRun, current: () => boolean): Promise<GhaActionResult | null> {
  const ok = await confirmer.ask(`GitHub stops ${runLabel(run)} in ${run.repo}; its running jobs end as canceled. ${sentAs(conn)}`, {
    title: 'Cancel the run?',
    confirmLabel: 'Cancel run',
    cancelLabel: 'Keep running',
    danger: true,
  });
  if (!ok || !current()) return null;
  return sendGhaAction(conn, { action: 'cancel', repo: run.repo, run_id: run.id, confirm_name: run.name }, 'Cancel sent', 'Couldn’t cancel the run');
}
