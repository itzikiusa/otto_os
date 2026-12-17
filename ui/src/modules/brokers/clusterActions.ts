// Keep the optional profile and section management flows out of the first
// cluster read. The page still checks workspace identity before dispatch.
import { toastError } from '../../lib/toastError';
import { brokers } from '../../lib/stores/brokers.svelte';
import { toasts } from '../../lib/toast.svelte';
import { confirmer } from '../../lib/confirm.svelte';
import { api } from '../../lib/api/client';
import type { BrokerCluster, ConnectionSection, TestClusterResp } from '../../lib/api/types';

export async function testConn(c: BrokerCluster) {
  try {
    const r = await api.post<TestClusterResp>(`/brokers/clusters/${encodeURIComponent(c.id)}/test`, {});
    if (r.ok) toasts.success('Connected', `${r.message} · ${r.latency_ms}ms`);
    else toasts.error('Couldn’t connect', r.message);
  } catch (e) {
    toastError('Couldn’t run the test', e);
  }
}

export async function removeCluster(c: BrokerCluster) {
  const ok = await confirmer.ask(
    `Remove cluster "${c.name}"? Topics on the broker are not touched.`,
    { title: 'Remove cluster', confirmLabel: 'Remove', danger: true },
  );
  if (!ok) return;
  try {
    await brokers.remove(c.id);
    toasts.success('Cluster removed');
  } catch (e) {
    toastError('Couldn’t remove', e);
  }
}

export async function newSection(parentId: string | null): Promise<void> {
  const name = await confirmer.promptText(parentId ? 'Sub-section name' : 'Section name', {
    title: parentId ? 'New sub-section' : 'New section',
    confirmLabel: 'Create',
    placeholder: 'e.g. Production',
  });
  if (!name) return;
  try {
    await brokers.createSection(parentId, name);
  } catch (e) {
    toastError('Couldn’t create the section', e);
  }
}

export async function renameSec(sec: ConnectionSection): Promise<void> {
  const name = await confirmer.promptText('Rename section', {
    title: 'Rename section',
    confirmLabel: 'Rename',
    initial: sec.name,
  });
  if (!name || name === sec.name) return;
  try {
    await brokers.renameSection(sec.id, name);
  } catch (e) {
    toastError('Couldn’t rename', e);
  }
}

export async function delSec(sec: ConnectionSection): Promise<void> {
  if (
    !(await confirmer.ask(
      `Delete section “${sec.name}”? Sub-sections are removed too and their clusters become ungrouped.`,
      { title: 'Delete section', confirmLabel: 'Delete', danger: true },
    ))
  )
    return;
  try {
    await brokers.deleteSection(sec.id);
  } catch (e) {
    toastError('Couldn’t delete', e);
  }
}

function isDescendantOf(nodeId: string, ancestorId: string): boolean {
  let cur = brokers.sections.find((s) => s.id === nodeId);
  while (cur?.parent_id) {
    if (cur.parent_id === ancestorId) return true;
    cur = brokers.sections.find((s) => s.id === cur!.parent_id);
  }
  return false;
}

export async function moveCluster(id: string, sectionId: string | null): Promise<void> {
  try {
    await brokers.moveCluster(id, sectionId);
  } catch (e) {
    toastError('Couldn’t move', e);
  }
}

export async function reparent(id: string, parentId: string | null): Promise<void> {
  const sec = brokers.sections.find((s) => s.id === id);
  if (!sec || (sec.parent_id ?? null) === parentId) return;
  if (parentId && (parentId === id || isDescendantOf(parentId, id))) {
    toasts.error('Invalid move', 'Cannot nest a section inside itself');
    return;
  }
  try {
    await brokers.reparentSection(id, parentId);
  } catch (e) {
    toastError('Couldn’t move', e);
  }
}
