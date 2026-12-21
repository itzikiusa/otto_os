// Write-action helpers & confirmation guards for the Jenkins console (items 9, 12, 13):
// Every mutating action captures its target controller and job BEFORE opening
// the confirmation dialog and validates that target at dispatch.
import { intended } from '../../../lib/receipts/send';
import { confirmProd, isProdEnv } from '../../../lib/confirmProd';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { jenkinsApi } from '../../../lib/api/jenkins';
import type { JenkinsController, JenkinsParamDef } from '../../../lib/api/types';
import { jenkinsExtApi } from './jenkinsExtApi';
import { jobLabel } from './jenkinsModel';
import { evaluateRerunGuard, type RunRerunAdvisory } from '../ciAnalysisModel';

export function whereText(full: string, ctrlName: string, n?: number): string {
  return `${jobLabel(full)}${n ? ` #${n}` : ''} on ${ctrlName}`;
}

/** Build: confirm what is sent (a password shows as set; on prod the job's
 *  name is typed), then queue it. `null` = not confirmed, or the page moved on. */
export async function runStartBuild(
  targetCtrl: JenkinsController,
  full: string,
  params: JenkinsParamDef[],
  values: Record<string, string>,
  stillTarget: () => boolean,
): Promise<{ queue_id?: number } | null> {
  const post = intended({ kind: 'build', controller: targetCtrl.id, job: full });
  const secret = new Set(params.filter((p) => p.kind === 'password').map((p) => p.name));
  const what = Object.entries(values)
    .map(([k, v]) => `${k} = ${secret.has(k) ? '••• (set)' : v}`)
    .join('\n');
  const ok = await confirmProd({
    env: targetCtrl.environment,
    where: `${jobLabel(full)} on ${targetCtrl.name}`,
    verb: 'Build',
    what: what || 'No parameters (the job’s defaults).',
    typed: isProdEnv(targetCtrl.environment) ? jobLabel(full) : undefined,
  });
  if (!ok || !stillTarget()) return null;
  return post(() => jenkinsApi.startBuild(targetCtrl.id, full, values, full), stillTarget);
}

export async function runAbort(opts: {
  targetCtrl: JenkinsController;
  full: string;
  number: number;
  stillTarget: () => boolean;
  onSent: () => void;
}): Promise<void> {
  const { targetCtrl, full, number: n } = opts;
  const ok = await confirmProd({
    env: targetCtrl.environment,
    where: whereText(full, targetCtrl.name, n),
    verb: 'Abort',
    what: 'The running build stops and Jenkins marks it Aborted.',
    typed: isProdEnv(targetCtrl.environment) ? jobLabel(full) : undefined,
    danger: true,
  });
  if (!ok || !opts.stillTarget()) return;
  try {
    await jenkinsApi.abort(targetCtrl.id, full, n, full);
    toasts.success('Abort sent', whereText(full, targetCtrl.name, n));
    opts.onSent();
  } catch (e) {
    toastError(`Couldn’t abort ${full} #${n}`, e);
  }
}

export async function runRebuild(opts: {
  targetCtrl: JenkinsController;
  full: string;
  number: number;
  stillTarget: () => boolean;
  /** Fresh build-number floor, read right before the POST (not before the
   *  confirm dialog) so a run started meanwhile isn't taken for ours. */
  onQueued: (queueId: number | undefined, beforeBuild: number) => void;
  latestBuild: () => number;
  advisory?: RunRerunAdvisory | null;
}): Promise<void> {
  const { targetCtrl, full, number: n, advisory } = opts;
  const guard = evaluateRerunGuard(advisory);
  const baseWhat = `Run #${n} again with the same script and parameters.`;
  const ok = await confirmProd({
    env: targetCtrl.environment,
    where: whereText(full, targetCtrl.name, n),
    verb: 'Rebuild',
    what: guard.warning ? `${guard.warning}\n\n${baseWhat}` : baseWhat,
    typed: isProdEnv(targetCtrl.environment) ? jobLabel(full) : undefined,
  });
  if (!ok || !opts.stillTarget()) return;
  try {
    const before = opts.latestBuild();
    const res = await jenkinsExtApi.rebuild(targetCtrl.id, full, n, full);
    toasts.success('Rebuild queued', whereText(full, targetCtrl.name, n));
    if (!opts.stillTarget()) return;
    opts.onQueued(res?.queue_id, before);
  } catch (e) {
    toastError(`Couldn’t rebuild ${full} #${n}`, e);
  }
}

export async function runRepoScan(opts: {
  targetCtrl: JenkinsController;
  targetJob: string;
  stillController: () => boolean;
  onStarted: () => void;
}): Promise<void> {
  const { targetCtrl, targetJob } = opts;
  const ok = await confirmProd({
    env: targetCtrl.environment,
    where: whereText(targetJob, targetCtrl.name),
    verb: 'Scan',
    title: 'Scan the repository now?',
    what: 'Jenkins re-reads the repository and adds or removes branch jobs.',
    typed: isProdEnv(targetCtrl.environment) ? jobLabel(targetJob) : undefined,
  });
  if (!ok || !opts.stillController()) return;
  try {
    await jenkinsApi.startBuild(targetCtrl.id, targetJob, {}, targetJob);
    toasts.success('Scan started', `${targetJob} on ${targetCtrl.name}`);
    opts.onStarted();
  } catch (e) {
    toastError(`Couldn’t scan ${targetJob}`, e);
  }
}
