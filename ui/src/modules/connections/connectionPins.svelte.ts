import { api } from '../../lib/api/client';
import type { Connection } from '../../lib/api/types';
import { auth } from '../../lib/stores/auth.svelte';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { lsGet, lsSet } from '../../lib/storage';
import { toastError } from '../../lib/toastError';
import type { ListItem } from './connectionRows';

// Connection pins belong to the profile. The separate Kafka API has no
// equivalent, so remember only those IDs for this workspace and person.
function clusterPins(key: string): Set<string> {
  try {
    const ids: unknown = JSON.parse(lsGet(key) ?? '[]');
    if (Array.isArray(ids)) return new Set(ids.filter((id) => typeof id === 'string'));
  } catch { /* Ignore corrupt local preferences. */ }
  return new Set();
}

export function createConnectionPins() {
  const key = $derived(`otto.connections.clusterPins:${auth.me?.id}:${ws.currentId}`);
  let local = $derived(clusterPins(key));
  let pending = $state<Record<string, boolean>>({});

  function isPinned(item: ListItem): boolean {
    return item.conn ? !!item.conn.pinned : local.has(item.id);
  }

  async function toggle(item: ListItem): Promise<void> {
    if (pending[item.id]) return;
    const pinned = !isPinned(item);
    if (item.cluster) {
      const next = new Set(local);
      if (pinned) next.add(item.id);
      else next.delete(item.id);
      local = next;
      lsSet(key, JSON.stringify([...next]));
      return;
    }
    const workspace = ws.currentId;
    pending[item.id] = true;
    try {
      const saved = await api.patch<Connection>(`/connections/${encodeURIComponent(item.id)}/pin`, { pinned });
      // An overlapping edit or deletion must not be undone by an older reply.
      const row = connectionList.rows.find(c => c.id === item.id);
      if (workspace === ws.currentId && row && !!row.pinned !== !!saved.pinned) {
        connectionList.upsert({ ...row, pinned: saved.pinned });
      }
    } catch (error) {
      toastError(pinned ? 'Couldn’t pin connection' : 'Couldn’t unpin connection', error);
    } finally {
      delete pending[item.id];
    }
  }

  function action(item: ListItem) {
    const pinned = isPinned(item);
    return {
      label: pinned ? 'Unpin' : 'Pin connection',
      icon: 'pin' as const,
      title: item.cluster ? 'Saved on this device' : 'Saved on the shared connection profile',
      disabled: pending[item.id] || (!item.cluster && !auth.can('connections', 'edit')),
      action: () => void toggle(item),
    };
  }

  return { isPinned, action };
}
