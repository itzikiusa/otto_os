// Argo CD actions of the CI/CD page (DESIGN §8): what each one says before it
// runs, the rules of its confirmation, the list the ⋯ menu and the phone's
// actions sheet both show, and the calls. Every action confirms what it does,
// on which application and who sees it; on a production-tagged connection
// everything that changes the cluster asks for the application's name.
// Nothing here runs on its own: each `run…` starts from a person's click.
import type { IconName } from '../../../lib/components/Icon.svelte';
import { confirmProd, isProdEnv, type ProdConfirm } from '../../../lib/confirmProd';
import { sentenceCase } from '../../../lib/status';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
import type { ArgoCdActionResult, ArgoCdAppDetail, ArgoCdConnection, ArgoCdHistoryEntry, ArgoCdRollout } from '../../../lib/api/types';
import { shortRev } from './argoModel';

/** A resource an action targets (a Rollout, a Deployment, …). */
export interface ArgoTarget {
  kind: string;
  name: string;
  namespace?: string;
  group?: string;
  version?: string;
}

export type AppActionId = 'sync' | 'refresh' | 'hard_refresh' | 'rollback' | 'stop';

/** The line every confirmation carries: who runs it and who sees it. */
export const whoSees = (conn: Pick<ArgoCdConnection, 'name'>): string =>
  `Argo CD runs it as the account of ${conn.name} and records it on the application: everyone who can see the application in Argo CD sees it.`;

export const whereText = (conn: Pick<ArgoCdConnection, 'name'>, app: string, target?: ArgoTarget): string =>
  `${app}${target ? ` · ${target.kind} ${target.name}` : ''} on ${conn.name} (Argo CD)`;

/** Refreshes only re-read git and the cluster; everything else changes the cluster. */
export const changesCluster = (id: string): boolean => id !== 'refresh' && id !== 'hard_refresh';

/** Argo CD's resource actions as the page names them (`verb`: the confirm
 *  button; a menu row adds "…" since it opens that confirmation). */
export const RESOURCE_ACTIONS: Record<string, { verb: string; about: string; icon: IconName; danger?: boolean }> = {
  restart: { verb: 'Restart', about: 'Restart the pods, one at a time.', icon: 'refresh' },
  resume: { verb: 'Promote', about: 'Resume the rollout: go on to the next step.', icon: 'arrowUp' },
  'promote-full': { verb: 'Promote full', about: 'Skip the remaining steps: the new version takes all traffic.', icon: 'arrowUp' },
  abort: { verb: 'Abort rollout', about: 'Stop the update and go back to the stable version.', icon: 'x', danger: true },
  retry: { verb: 'Retry', about: 'Start the aborted update again.', icon: 'refresh' },
  pause: { verb: 'Pause', about: 'Hold the rollout where it is.', icon: 'pause' },
  'skip-current-step': { verb: 'Skip current step', about: 'Move past the current step.', icon: 'arrowUp' },
};
export const resourceActionLabel = (name: string): string => RESOURCE_ACTIONS[name]?.verb ?? sentenceCase(name);

const APP_ACTIONS: Record<Exclude<AppActionId, 'sync'>, { verb: string; what: string; danger?: boolean }> = {
  refresh: { verb: 'Refresh', what: 'Compare git with the cluster again. Nothing in the cluster changes.' },
  hard_refresh: { verb: 'Hard refresh', what: 'Regenerate the manifests from git and compare again. Nothing in the cluster changes.' },
  rollback: { verb: 'Roll back', what: '', danger: true },
  stop: { verb: 'Stop sync', what: 'Terminate the running sync. Resources it already applied stay as they are.', danger: true },
};

/** The confirmation of one action (exported for tests). */
export function confirmFor(conn: ArgoCdConnection, app: string, o: { id: string; verb: string; what: string; danger?: boolean; target?: ArgoTarget }): ProdConfirm {
  return {
    env: conn.environment,
    where: whereText(conn, app, o.target),
    verb: o.verb,
    title: isProdEnv(conn.environment) ? `${o.verb} on production?` : `${o.verb}?`,
    what: `${o.what} ${whoSees(conn)}`,
    typed: isProdEnv(conn.environment) && changesCluster(o.id) ? app : undefined,
    danger: o.danger ?? false,
    readOnly: !changesCluster(o.id),
  };
}

/** The Sync dialog's button is enabled: on production only once the name is typed. */
export const syncReady = (conn: Pick<ArgoCdConnection, 'environment'>, app: string, typed: string): boolean =>
  !isProdEnv(conn.environment) || typed.trim() === app;

/** Why Roll back cannot run for this application (null = it can). */
export function rollbackBlocked(detail: Pick<ArgoCdAppDetail, 'auto_sync' | 'history'>): string | null {
  if (detail.auto_sync) return 'Auto-sync is on: Argo CD refuses a rollback until it is turned off';
  if (detail.history.length < 2) return 'No earlier sync in History';
  return null;
}

export interface ArgoActionItem {
  id: string;
  label: string;
  about: string;
  icon: IconName;
  danger?: boolean;
  /** Why it is unavailable (shown, the row disabled). */
  disabled?: string;
  /** A heading the item sits under (a Rollout's own verbs). */
  group?: string;
  run: () => void;
}

/** The application's actions for the ⋯ menu and the phone's actions sheet:
 *  Sync…, Refresh, Hard refresh, Roll back…, Stop sync, then each Rollout's
 *  own verbs (the ones Argo CD offers for it, disabled ones with the reason). */
export function appActionItems(o: {
  detail: ArgoCdAppDetail;
  rollouts: readonly ArgoCdRollout[];
  canEdit: boolean;
  onsync: () => void;
  onapp: (id: Exclude<AppActionId, 'sync' | 'rollback'>) => void;
  onrollback: () => void;
  onresource: (action: string, target: ArgoTarget) => void;
}): ArgoActionItem[] {
  const edit = o.canEdit ? undefined : 'Needs CI Edit';
  const running = o.detail.operation?.phase === 'Running' || o.detail.operation?.phase === 'Terminating';
  const items: ArgoActionItem[] = [
    { id: 'sync', label: 'Sync…', about: 'Apply git to the cluster. Options: revision, prune, dry run', icon: 'play', disabled: edit, run: o.onsync },
    { id: 'refresh', label: 'Refresh', about: 'Compare git with the cluster again', icon: 'refresh', disabled: edit, run: () => o.onapp('refresh') },
    { id: 'hard_refresh', label: 'Hard refresh', about: 'Also regenerate the manifests', icon: 'refresh', disabled: edit, run: () => o.onapp('hard_refresh') },
    { id: 'rollback', label: 'Roll back…', about: 'To an earlier sync in History', icon: 'undo', danger: true, disabled: edit ?? rollbackBlocked(o.detail) ?? undefined, run: o.onrollback },
    { id: 'stop', label: 'Stop sync…', about: running ? 'Terminate the running sync' : 'No sync is running', icon: 'stop', danger: true, disabled: edit ?? (running ? undefined : 'No sync is running'), run: () => o.onapp('stop') },
  ];
  for (const r of o.rollouts) {
    const target: ArgoTarget = { kind: 'Rollout', name: r.name, namespace: r.namespace, group: 'argoproj.io', version: 'v1alpha1' };
    for (const a of r.actions) {
      const spec = RESOURCE_ACTIONS[a.name];
      items.push({
        id: `${r.namespace}/${r.name}:${a.name}`,
        label: `${resourceActionLabel(a.name)}…`,
        about: spec?.about ?? `Argo CD’s ${a.name} action`,
        icon: spec?.icon ?? 'zap',
        danger: spec?.danger,
        disabled: edit ?? (a.disabled ? 'Not available in this state' : undefined),
        group: `Rollout · ${r.name}`,
        run: () => o.onresource(a.name, target),
      });
    }
  }
  return items;
}

const done = (label: string, conn: ArgoCdConnection, app: string, r: ArgoCdActionResult, target?: ArgoTarget): ArgoCdActionResult => {
  toasts.success(label, r.message || whereText(conn, app, target));
  return r;
};

/** Refresh, Hard refresh or Stop sync, after the confirmation. */
export async function runAppAction(conn: ArgoCdConnection, ref: ArgoAppRef, id: 'refresh' | 'hard_refresh' | 'stop'): Promise<ArgoCdActionResult | null> {
  const spec = APP_ACTIONS[id];
  if (!(await confirmProd(confirmFor(conn, ref.app, { id, ...spec })))) return null;
  try {
    const r = id === 'stop' ? await argocdApi.stop(ref, ref.app) : await argocdApi.refresh(ref, id === 'hard_refresh');
    return done(id === 'stop' ? 'Sync stopped' : 'Refresh requested', conn, ref.app, r);
  } catch (e) {
    toastError(`Couldn’t ${spec.verb.toLowerCase()} ${ref.app}`, e);
    return null;
  }
}

/** Roll back to one history entry, after the confirmation. */
export async function runRollback(conn: ArgoCdConnection, ref: ArgoAppRef, entry: ArgoCdHistoryEntry, sequence?: string, current?: ArgoCdHistoryEntry): Promise<ArgoCdActionResult | null> {
  const review = sequence ? ` Reviewed order (for reference only) · ${sequence}` : '';
  const what = `Deploy history entry #${entry.id} (revision ${shortRev(entry.revision)}) again. Argo CD applies that revision’s manifests; auto-sync stays off.${review}`;
  if (!(await confirmProd(confirmFor(conn, ref.app, { id: 'rollback', verb: 'Roll back', what, danger: true })))) return null;
  try {
    if (current) {
      const latest = await argocdApi.app(ref);
      if (latest.auto_sync || latest.history[0]?.id !== current.id || latest.history[0].revision !== current.revision ||
          !latest.history.some(h => h.id === entry.id && h.revision === entry.revision)) {
        throw new Error('Deployment history changed. Review the rollback again.');
      }
    }
    return done('Rollback started', conn, ref.app, await argocdApi.rollback(ref, { confirm_name: ref.app, id: entry.id }));
  } catch (e) {
    toastError(`Couldn’t roll back ${ref.app}`, e);
    return null;
  }
}

/** One of Argo CD's resource actions on a resource of the application. */
export async function runResourceAction(conn: ArgoCdConnection, ref: ArgoAppRef, action: string, target: ArgoTarget, weights = ''): Promise<ArgoCdActionResult | null> {
  const spec = RESOURCE_ACTIONS[action];
  const verb = resourceActionLabel(action);
  const ok = await confirmProd(confirmFor(conn, ref.app, { id: action, verb, what: [spec?.about ?? `Run Argo CD’s ${action} action.`, weights].filter(Boolean).join(' '), danger: spec?.danger, target }));
  if (!ok) return null;
  try {
    const r = await argocdApi.resourceAction(ref, { confirm_name: ref.app, action, ...target });
    return done(`${verb} sent`, conn, ref.app, r, target);
  } catch (e) {
    toastError(`Couldn’t run ${verb} on ${target.name}`, e);
    return null;
  }
}
