import type { ContainersController } from './containersStore.svelte';
import { previewText } from './engine-review';
import { containersApi } from '../../lib/api/containers';
import { confirmer } from '../../lib/confirm.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { formatBytes } from '../../lib/metric-format';
import { plural } from '../../lib/plural';
import type { PruneScope } from '../../lib/api/types/containers';

export async function reviewPrune(ctrl: ContainersController, scope: PruneScope, current: () => boolean): Promise<void> {
  const target = ctrl.activeContextKey;
  let applied = false;
  try {
    const plan = await containersApi.preview(scope, target);
    if (!current()) return;
    const count = plan.rows.filter((r) => !r.keep).length;
    const ok = await confirmer.ask(
      `${ctrl.activeContextLabel} · ${ctrl.status?.socket_path}\nVolumes stay protected. Removed containers lose their writable layers.\n\n${previewText(plan)}`,
      {
        title: count ? 'Review resources to prune' : 'No safe items to prune',
        confirmLabel: count ? `Remove ${plural(count, 'item')}` : 'Close',
        danger: count > 0,
      },
    );
    if (!ok || !count || !current()) return;
    applied = true;
    const res = await containersApi.apply(scope, plan.fingerprint, target);
    if (!current()) return;
    const total =
      res.containers_deleted.length +
      res.images_deleted.length +
      res.networks_deleted.length +
      res.volumes_deleted.length;
    const errors = res.errors ?? [];
    if (errors.length > 0) {
      const deletedNote =
        total > 0
          ? `Removed ${plural(total, 'item')}${res.space_reclaimed_bytes > 0 ? ` (${formatBytes(res.space_reclaimed_bytes)})` : ''}. `
          : '';
      toasts.warn(
        'System prune partially completed',
        `${deletedNote}Failed: ${errors.map((e) => `${e.phase} (${e.error})`).join(' · ')}`,
      );
    } else {
      toasts.success(
        total > 0 ? `Pruned ${plural(total, 'item')}` : 'Nothing to prune',
        res.space_reclaimed_bytes > 0 ? `Reclaimed ${formatBytes(res.space_reclaimed_bytes)}` : undefined,
      );
    }
  } catch (e) {
    if (current()) {
      toastError('Couldn’t prune container resources', e);
    }
  } finally {
    if (applied && current()) {
      ctrl.invalidateUsage(false);
      // The container tab reuses any nonempty list on return. A prune
      // elsewhere can remove stopped containers even on a partial failure.
      const containers = ctrl.activeTab !== 'containers' ? ctrl.loadContainers() : null;
      await Promise.all([containers, ctrl.refreshActiveTab()]);
    }
  }
}
