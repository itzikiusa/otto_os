// Factory's writes, each one a person's click: control (start / hold / pause /
// resume / stop / continue), resolve a gate, steer the lead, rename, delete, copy a link. Every
// write takes the detail the daemon returns into the store (one source of
// truth); a failure toasts "Couldn’t <verb> …" with the human cause.
import * as factoryApi from '../../lib/api/factory';
import type { FactoryControlAction, FactoryGateAction, FactoryItemDetail } from '../../lib/api/types';
import { copyWithToast } from '../../lib/clipboard';
import { confirmer } from '../../lib/confirm.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import { overLimit, type ItemAction } from './factoryModel';
import { factory } from './factoryStore.svelte';

export function itemLink(id: string, loc: { origin: string; pathname: string } = window.location): string {
  return `${loc.origin}${loc.pathname}#/factory/${encodeURIComponent(id)}`;
}
export function copyItemLink(id: string): Promise<boolean> {
  return copyWithToast(itemLink(id), 'Work item link');
}

/** Each control as a person reads it: "Couldn’t <verb> F-3", "<done> F-3", and what happens next. */
const CONTROL: Record<FactoryControlAction | 'start' | 'continue', { verb: string; done: string; next?: string }> = {
  start: { verb: 'start', done: 'Started' },
  pause: { verb: 'pause', done: 'Paused' },
  resume: { verb: 'resume', done: 'Resumed' },
  stop: { verb: 'stop', done: 'Stopped' },
  retry: { verb: 'start', done: 'Trying again:' },
  continue: { verb: 'continue', done: 'Continuing' },
  queue: { verb: 'queue', done: 'In the queue:', next: 'It starts by itself when a slot is free.' },
  run_next: { verb: 'move', done: 'Next to run:', next: 'It takes the next free slot.' },
  start_over: { verb: 'start over', done: 'Started over:' },
  hold: { verb: 'hold', done: 'On hold:', next: 'It waits until you start it or put it back in the queue.' },
};

/** One control of an item; `as` names it when the daemon's verb is not the
 *  person's (Start now is `resume`). Stop asks first. Resolves true when it
 *  went through. */
export async function controlItem(d: Pick<FactoryItemDetail, 'id' | 'key' | 'title'>, action: FactoryControlAction, as: keyof typeof CONTROL = action, next: string | null = CONTROL[as].next ?? null): Promise<boolean> {
  if (action === 'stop') {
    const ok = await confirmer.ask(`Agents stop working on ${d.key} “${d.title}”. The branch and any pull request stay as they are; a stopped item can’t be resumed, only started over as a new one.`, {
      title: `Stop ${d.key}?`,
      confirmLabel: 'Stop work item',
      danger: true,
    });
    if (!ok) return false;
  }
  try {
    factory.put(await factoryApi.controlFactoryItem(d.id, { action }));
    toasts.success(`${CONTROL[as].done} ${d.key}`, next ?? undefined);
    return true;
  } catch (e) {
    toastError(`Couldn’t ${CONTROL[as].verb} ${d.key}`, e);
    return false;
  }
}

/** One of `startActions` (Start now, Run next, Hold, Put in the queue, Resume, Continue, Start over). */
export function runAction(d: Pick<FactoryItemDetail, 'id' | 'key' | 'title' | 'workspace_id'>, a: ItemAction): Promise<boolean> {
  if (a.control === null) return import('./setup/startOver').then((m) => m.startOver(d));
  if (a.id === 'start') return controlItem(d, 'resume', 'start', overLimit(factory.slots[d.workspace_id]));
  if (a.id === 'continue') return controlItem(d, 'retry', a.label === 'Continue' ? 'continue' : 'retry');
  return controlItem(d, a.control);
}

/** Resolve a gate with one of its own actions. A 409 (already closed) refetches. */
export async function resolveGate(itemId: string, gateId: string, action: FactoryGateAction, answer?: string): Promise<boolean> {
  try {
    factory.put(await factoryApi.resolveFactoryGate(itemId, gateId, { action: action.id, ...(answer ? { answer } : {}) }));
    return true;
  } catch (e) {
    if ((e as { status?: number } | null)?.status === 409) {
      toasts.info('Already decided', 'Someone else answered this first. The item now shows the latest state.');
      void factory.loadItem(itemId);
      return false;
    }
    toastError(`Couldn’t ${action.label.toLowerCase()}`, e);
    return false;
  }
}

/** Tell the lead agent something (optionally: rethink the plan). */
export async function sendDirection(itemId: string, message: string, rethink: boolean): Promise<boolean> {
  try {
    factory.put(await factoryApi.directFactoryItem(itemId, { message, ...(rethink ? { rethink: true } : {}) }));
    toasts.success(rethink ? 'Sent. The lead will rethink the plan.' : 'Sent to the lead');
    return true;
  } catch (e) {
    toastError('Couldn’t send your message to the lead', e);
    return false;
  }
}

export async function renameItem(d: Pick<FactoryItemDetail, 'id' | 'key' | 'title'>): Promise<void> {
  const title = await confirmer.promptText(`A new title for ${d.key}.`, {
    title: 'Rename work item',
    confirmLabel: 'Rename',
    initial: d.title,
    validate: (v) => (v.trim() ? null : 'A title is required.'),
  });
  if (title == null || title.trim() === d.title) return;
  try {
    factory.put(await factoryApi.patchFactoryItem(d.id, { title: title.trim() }));
  } catch (e) {
    toastError(`Couldn’t rename ${d.key}`, e);
  }
}

/** Archive a finished item (never its flow run, branch or pull request). */
export async function deleteItem(d: Pick<FactoryItemDetail, 'id' | 'key' | 'title'>): Promise<boolean> {
  const ok = await confirmer.ask(`${d.key} “${d.title}” leaves the queue. Its branch, pull request and agent threads are kept.`, {
    title: `Delete ${d.key}?`,
    confirmLabel: 'Delete work item',
    danger: true,
  });
  if (!ok) return false;
  try {
    await factoryApi.deleteFactoryItem(d.id);
    factory.forget(d.id);
    toasts.success(`Deleted ${d.key}`);
    return true;
  } catch (e) {
    toastError(`Couldn’t delete ${d.key}`, e);
    return false;
  }
}
