import { api } from '../../lib/api/client';
import { brokers } from '../../lib/stores/brokers.svelte';
import type { BrokerCluster, Connection, ConnectionSection } from '../../lib/api/types';
import { confirmer } from '../../lib/confirm.svelte';
import { connectionList } from '../../lib/stores/connectionList.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';

export type ConnectionPrompt =
  | { action: 'duplicate'; profile: Connection; edit: (copy: Connection) => void }
  | { action: 'removeProfile'; profile: Connection }
  | { action: 'removeCluster'; cluster: BrokerCluster }
  | { action: 'create'; parent?: ConnectionSection }
  | { action: 'rename' | 'delete'; section: ConnectionSection };

/** Only load the prompts when requested. An account or workspace change
 * while the dialog is open must never send the answer into the new list. */
export async function promptConnection(
  request: ConnectionPrompt, workspace: string, current: () => boolean, refresh: () => Promise<void>,
): Promise<void> {
  if (request.action === 'duplicate') {
    try {
      const copy = await api.post<Connection>(`/connections/${encodeURIComponent(request.profile.id)}/duplicate`, {});
      if (!current()) return;
      connectionList.upsert(copy);
      request.edit(copy);
      toasts.info('Configuration duplicated', 'Set a password for the new connection. Access grants were not copied.');
    } catch (e) {
      if (current()) toastError('Couldn’t duplicate connection', e);
    }
    return;
  }
  if (request.action === 'removeProfile') {
    const c = request.profile;
    const ok = await confirmer.ask(`Delete “${c.name}”? The connection profile and its saved password are removed from Otto.`, {
      title: 'Delete connection', confirmLabel: 'Delete', danger: true,
    });
    if (!ok || !current()) return;
    try {
      await api.del(`/connections/${encodeURIComponent(c.id)}`);
      if (current()) connectionList.remove(c.id);
    } catch (e) {
      toastError(`Couldn’t delete ${c.name}`, e);
    }
    return;
  }
  if (request.action === 'removeCluster') {
    const cl = request.cluster;
    const ok = await confirmer.ask(`Remove cluster “${cl.name}”? Its saved settings and Keychain secrets are removed from Otto; topics on the broker are not touched.`, {
      title: 'Remove cluster', confirmLabel: 'Remove', danger: true,
    });
    if (!ok || !current()) return;
    try {
      await brokers.remove(cl.id);
      toasts.success('Cluster removed');
    } catch (e) {
      toastError('Couldn’t remove', e);
    }
    return;
  }
  if (request.action === 'create') {
    const parentId = request.parent?.id ?? null;
    const name = await confirmer.promptText(parentId ? 'Sub-section name' : 'Section name', {
      title: parentId ? 'New sub-section' : 'New section', confirmLabel: 'Create', placeholder: 'e.g. AWS · STG',
    });
    if (!name || !current()) return;
    try {
      const sec = await api.post<ConnectionSection>(`/workspaces/${encodeURIComponent(workspace)}/connection-sections`, { name, parent_id: parentId });
      if (current()) connectionList.sections = [...connectionList.sections, sec];
    } catch (e) {
      toastError('Couldn’t create the section', e);
    }
    return;
  }
  const sec = request.section;
  const path = `/connection-sections/${encodeURIComponent(sec.id)}`;
  if (request.action === 'rename') {
    const name = await confirmer.promptText('Rename section', { title: 'Rename section', confirmLabel: 'Rename', initial: sec.name });
    if (!name || name === sec.name || !current()) return;
    try {
      const updated = await api.patch<ConnectionSection>(path, { name });
      if (current()) connectionList.sections = connectionList.sections.map(s => s.id === sec.id ? updated : s);
    } catch (e) {
      toastError('Couldn’t rename', e);
    }
    return;
  }
  const ok = await confirmer.ask(`Delete section “${sec.name}”? Sub-sections are removed too and their connections become ungrouped.`, {
    title: 'Delete section', confirmLabel: 'Delete', danger: true,
  });
  if (!ok || !current()) return;
  try {
    await api.del(path);
    if (current()) void refresh();
  } catch (e) {
    toastError('Couldn’t delete', e);
  }
}
