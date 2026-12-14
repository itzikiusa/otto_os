// Reserve an intent atomically across tabs BEFORE dispatch. A crash leaves a
// recoverable pending receipt. The transaction never spans a network request.
import { newId } from '../id';
import { clearWarning } from './warnings';
import { confirmer } from '../confirm.svelte';
import { afterFailure, describe, verbs, destination, receiptOf, reference, retain, targetOf, unsettled, type Receipt, type Target } from './model';

const table = 'receipts';
export const changed = 'otto:receipts';
const journalError = () => new Error('Couldn’t save an action receipt. Check device storage before trying again.');
const snapshots = new Map<string, Receipt[]>();
const temporary = new Map<string, Receipt[]>();
const local = (key: string) => temporary.get(key) ?? [];
const notify = () => window.dispatchEvent(new Event(changed));

function open() {
  return new Promise<IDBDatabase>((resolve, reject) => {
    const req = indexedDB.open('otto-action-receipts', 1);
    req.onupgradeneeded = () => req.result.createObjectStore(table);
    req.onsuccess = () => resolve(req.result);
    req.onerror = req.onblocked = () => reject(journalError());
  });
}

type Edit = (rows: Receipt[]) => Receipt[];
async function durable(key: string, edit?: Edit): Promise<Receipt[]> {
  const db = await open().catch(() => { throw journalError(); });
  try {
    return await new Promise<Receipt[]>((resolve, reject) => {
      const tx = db.transaction(table, edit ? 'readwrite' : 'readonly');
      let result: Receipt[] = [];
      const store = tx.objectStore(table);
      const read = store.get(key);
      tx.onabort = () => reject(journalError());
      tx.oncomplete = () => {
        snapshots.set(key, result);
        if (edit) notify();
        resolve(result);
      };
      read.onsuccess = () => {
        try {
          const raw = read.result ?? [];
          if (!Array.isArray(raw)) throw journalError();
          result = raw.map(v => {
            const row = receiptOf(v);
            if (!row) throw journalError();
            return row;
          });
          if (edit) {
            snapshots.set(key, result);
            result = retain(edit(result));
            store.put(result, key);
          }
        } catch (error) {
          reject(error);
          tx.abort();
        }
      };
    });
  } finally { db.close(); }
}

export async function receipts(key: string) {
  let unavailable = false;
  const rows = await durable(key).catch(() => {
    unavailable = true;
    return snapshots.get(key) ?? [];
  });
  return { rows: [...local(key), ...rows].sort((a, b) => b.at - a.at), unavailable, temporary: local(key).length > 0 };
}

class Unknown extends Error {
  readonly row: Receipt;
  constructor(row: Receipt) {
    super('Check Action receipts on Home before trying again. Otto won’t resend an unconfirmed action.');
    this.name = 'UncertainDelivery';
    this.row = row;
  }
}
function check(rows: Receipt[], target: Target) {
  const prior = rows.find(r => unsettled(r) && destination(r.target) === destination(target));
  if (prior) throw new Unknown(prior);
}

function editLocal(key: string, edit: Edit) {
  temporary.set(key, retain(edit(local(key))));
  notify();
}

async function reserve(key: string, first: Receipt, current: () => boolean) {
  const protect = (rows: Receipt[]) => {
    check(local(key), first.target);
    check(rows, first.target);
    return [first, ...rows];
  };
  try {
    await durable(key, protect);
    return;
  } catch (error) {
    if (error instanceof Unknown) throw error;
    // A known uncertain send remains protected even if storage goes offline.
    protect(snapshots.get(key) ?? []);
  }
  const proceed = current() && await confirmer.ask(
    verbs[first.target.kind] + ' · ' + describe(first) +
    '\n\nDevice storage is unavailable. Otto can only check for duplicate submissions in this window until it reloads. Check the destination for previous attempts first.',
    { title: 'Send without a saved receipt?', confirmLabel: 'Send once' });
  if (!proceed) throw Object.assign(new Error('Nothing was sent.'), { name: 'ReceiptCanceled' });
  // Recheck after the prompt. A different submit may have started by now.
  protect(snapshots.get(key) ?? []);
  editLocal(key, rows => [first, ...rows]);
}

const inFlight = new Set<string>();

async function lock<T>(id: string, fn: () => Promise<T>): Promise<T> {
  if (!navigator.locks) return fn();
  return navigator.locks.request('otto.receipt.' + id, { ifAvailable: true }, lock => {
    if (!lock) throw new Error('This action is still being sent.');
    return fn();
  });
}

export async function sendOnce<T>(key: string, raw: Target, send: () => Promise<T>, current: () => boolean): Promise<T> {
  const target = targetOf(raw);
  if (!target || !key) throw new Error('Check the destination before sending.');
  const id = newId();
  return lock(id, async () => {
    const at = Date.now();
    const first: Receipt = { id, target, at, changed: at, state: 'pending' };
    const finish = async (state: Receipt['state'], result?: T) => {
      const replace: Edit = rows => rows.map(row =>
        row.id === id ? { ...first, state, changed: Date.now(), ...reference(target, result) } : row);
      if (local(key).some(row => row.id === id)) editLocal(key, replace);
      else await durable(key, replace);
      if (state !== 'unknown' && state !== 'pending') clearWarning(id);
    };
    inFlight.add(id);
    try {
      await reserve(key, first, current);
      if (!current()) {
        await finish('unsent');
        throw new Error('The destination changed. Check it and try again.');
      }
      let result: T;
      try {
        result = await send();
      } catch (error) {
        const state = afterFailure(error);
        await finish(state).catch(() => { /* the pending reservation remains */ });
        throw state === 'unknown' ? new Unknown({ ...first, state }) : error;
      }
      // A local failure after acceptance must never turn success into a
      // retryable network failure. Keep the original reservation in that case.
      await finish('accepted', result).catch(() => {});
      return result;
    } catch (error) {
      if (error instanceof Unknown) {
        const row = error.row;
        Object.assign(error, { record: () => confirmResult(key, row, current) });
      }
      throw error;
    } finally { inFlight.delete(id); }
  });
}

// Pending survives a crashed tab. Web Locks distinguish that case from an
// in-flight request. On older browsers allow a grace period before verification.
export async function confirmResult(key: string, row: Receipt, current: () => boolean) {
  if (!current()) return false;
  const { value } = await confirmer.choose(
    verbs[row.target.kind] + ' · ' + describe(row) +
    '\n\nCheck the destination first. Recording the result only updates this device. If you’re unsure, cancel to keep repeat submissions blocked.',
    { title: 'What did you verify?', options: [
      { label: 'It arrived', value: 'sent' },
      { label: 'It wasn’t sent', value: 'unsent' },
    ] });
  if (!value || !current()) return false;
  const { id } = row;
  await lock(id, async () => {
    const replace: Edit = rows => rows.map(r => {
      if (r.id !== id || !unsettled(r)) return r;
      if (inFlight.has(id) || (!navigator.locks && r.state === 'pending' && Date.now() - r.at < 120_000)) {
        throw new Error('This action may still be sending. Check again shortly.');
      }
      return { ...r, state: value === 'sent' ? 'verified' : 'unsent', changed: Date.now() };
    });
    if (local(key).some(r => r.id === id)) editLocal(key, replace);
    else await durable(key, replace);
  });
  clearWarning(id);
  return value;
}
