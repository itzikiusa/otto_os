// What a person does with presets (logins, header groups and scripts): save a part
// of the open request under a name, use one in it, make it the request's own
// again, and rename or delete one. The dialog and the tabs share these.
import { ApiError } from '../../../lib/api/client';
import {
  addLink, groupRows, headersCopy, moveLink, joinScripts, namesText, removeLink, slotKind, usedText, withLogin, type SavedSlot,
} from '../../../lib/api/savedParts';
import { isCompiled, langLabel, type ScriptText } from '../../../lib/api/scriptLangs';
import type { ApiKeyVal, ApiSavedKind, ApiSavedPart, Id, MessageField } from '../../../lib/api/types';
import { confirmer } from '../../../lib/confirm.svelte';
import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
import { apiClient, withMessage, type ApiDraft } from '../../../lib/stores/apiClient.svelte';
import { savedAccess } from '../../../lib/stores/apiClient/savedAccess.svelte';
import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
import { scriptRuns } from '../../../lib/stores/apiClient/scriptRuns.svelte';
import { scriptPlace, typedScripts } from '../../../lib/stores/apiClient/typedScripts';
import { toastError } from '../../../lib/toastError';
import { toasts } from '../../../lib/toast.svelte';
import { EXAMPLES } from './scriptExamples';

export const KIND_WORD: Record<ApiSavedKind, string> = { auth: 'login preset', headers: 'headers preset', script: 'script preset' };
type Slot = 'pre' | 'post';
const script = (d: ApiDraft, slot: Slot): ScriptText => (slot === 'pre' ? { code: d.pre_request_script ?? '', lang: d.pre_lang } : { code: d.post_response_script ?? '', lang: d.post_lang });
const withScript = (d: ApiDraft, slot: Slot, { code, lang }: ScriptText): ApiDraft =>
  (slot === 'pre' ? { ...d, pre_request_script: code, pre_lang: lang } : { ...d, post_response_script: code, post_lang: lang });

/** The request's own headers: a message keeps them with its settings. */
const ownHeaders = (d: ApiDraft): readonly ApiKeyVal[] => (d.kind === 'message' ? (d.message?.headers ?? []) : d.headers);
function withHeaders(d: ApiDraft, rows: ApiKeyVal[]): ApiDraft {
  if (d.kind !== 'message') return { ...d, headers: rows };
  return d.message ? withMessage(d, { ...d.message, headers: rows.map((r) => ({ ...r, enabled: r.enabled !== false })) }) : d;
}

/** A name this workspace doesn't have for that kind yet; null when declined. */
function askName(kind: ApiSavedKind, title: string, confirmLabel: string, initial = '', self?: Id): Promise<string | null> {
  const wid = apiClient.wsId();
  const taken = new Set(savedParts.of(kind).filter((p) => p.workspace_id === wid && p.id !== self).map((p) => p.name.trim().toLowerCase()));
  return confirmer.promptText('Name', {
    title, confirmLabel, initial, placeholder: kind === 'auth' ? 'Platform token' : kind === 'headers' ? 'Tenant headers' : 'Add a trace id',
    validate: (v) => (taken.has(v.trim().toLowerCase()) ? `Another ${KIND_WORD[kind]} has this name.` : null),
  });
}

/** Save a part of the open request, which uses the saved one from then on. */
async function save(kind: ApiSavedKind, title: string, data: ApiSavedPart['data'], use: (d: ApiDraft, id: Id, untouched: boolean) => ApiDraft): Promise<boolean> {
  const owner = apiClient.draft;
  await savedAccess.warm();
  const name = (await askName(kind, title, 'Save'))?.trim();
  if (!name) return false;
  try {
    const part = await savedParts.create(kind, name, data);
    const now = apiClient.draft;
    // Another tab came to the front meanwhile: the part is saved, that tab isn't changed.
    if (now.tabId !== owner.tabId) { toasts.success(`Saved “${name}”`); return true; }
    apiClient.draft = use(now, part.id, now === owner);
    toasts.success(`Saved “${name}”`, 'This request uses it now. Save the request to keep that.');
    return true;
  } catch (e) {
    toastError(`Couldn’t save the ${KIND_WORD[kind]}`, e);
    return false;
  }
}

export function saveLogin(): Promise<unknown> {
  const { auth } = apiClient.draft;
  return save('auth', 'Save login as preset', { auth }, (d, id, same) =>
    (same || d.auth === auth ? { ...d, auth: { type: 'none' }, saved: withLogin(d.saved, id) } : d));
}

export function saveHeaders(): Promise<unknown> {
  const d = apiClient.draft, rows = ownHeaders(d);
  // A typed attribute (SQS) stays: a group holds text.
  const typed = (r: ApiKeyVal) => !!(r as Partial<MessageField>).type && (r as Partial<MessageField>).type !== 'String';
  const { group, keep } = groupRows(rows.filter((r) => !typed(r)), d.kind !== 'message' && d.body_mode !== 'none');
  if (!group.length) { toasts.info('No headers to save', 'Fill in a header name first.'); return Promise.resolve(); }
  const plain = group.map((r) => ({ key: r.key, value: r.value, enabled: r.enabled !== false }));
  return save('headers', 'Save headers as preset', { headers: plain }, (now, id) =>
    ({ ...withHeaders(now, ownHeaders(now) === rows ? [...rows.filter(typed), ...keep] : [...ownHeaders(now)]), saved: addLink(now.saved, 'headers', id) }));
}

export async function saveScript(slot: Slot): Promise<void> {
  const own = script(apiClient.draft, slot), place = scriptPlace(apiClient.draft.tabId, slot);
  const typed = typedScripts.has(place, own.code);
  const saved = await save('script', 'Save script as preset', { code: own.code, ...(own.lang ? { lang: own.lang } : {}) }, (d, id) =>
    ({ ...(script(d, slot).code === own.code ? withScript(d, slot, { code: '', lang: own.lang }) : d), saved: addLink(d.saved, slot, id) }));
  if (saved && typed && own.lang) void scriptRuns.approve(own.lang, own.code);
}

/** The menu of what can be added to a place of the open request. */
export async function addMenu(el: Element, slot: SavedSlot): Promise<void> {
  const kind = slotKind(slot);
  await savedAccess.warm();
  const linked = new Set(apiClient.draft.saved?.[slot] ?? []);
  const items: MenuItem[] = savedParts.of(kind).filter((p) => !linked.has(p.id)).map((p) => ({
    label: p.name,
    action: () => { apiClient.draft = { ...apiClient.draft, saved: addLink(apiClient.draft.saved, slot, p.id) }; },
  }));
  if (!items.length) items.push({ disabled: true, label: savedParts.error ? 'Couldn’t load the list' : linked.size ? 'All of them are in use here' : `No ${kind === 'script' ? 'script' : 'headers'} presets yet` });
  items.push({ separator: true, pinned: true }, { label: 'All presets…', icon: 'layers', pinned: true, action: () => savedAccess.open(kind) });
  ctxMenu.showAt(el, items, { filter: items.length > 10 });
}

export function exampleMenu(el: Element, slot: Slot): void {
  const { lang } = script(apiClient.draft, slot);
  ctxMenu.showAt(el, (EXAMPLES[lang ?? 'js']?.[slot] ?? []).map((x) => ({ label: x.label, action: () => void insertExample(slot, x.code) })), { wide: true });
}
/** Below what is there; a program has one main, so there it takes its place. */
async function insertExample(slot: Slot, example: string): Promise<void> {
  const d = apiClient.draft, own = script(d, slot), one = isCompiled(own.lang) && !!own.code.trim();
  if (one && !(await confirmer.ask(`A ${langLabel(own.lang)} script is one program, so the example takes the place of yours.`, { title: 'Replace your script?', confirmLabel: 'Replace', danger: true }))) return;
  if (apiClient.draft !== d) return;
  const code = own.code.trim() && !one ? `${own.code.trimEnd()}\n\n${example}` : example;
  typedScripts.edited(scriptPlace(d.tabId, slot), one ? '' : own.code, code);
  apiClient.draft = withScript(d, slot, { code, lang: own.lang });
}

export const move = (slot: SavedSlot, id: Id, by: -1 | 1): void => { apiClient.draft = { ...apiClient.draft, saved: moveLink(apiClient.draft.saved, slot, id, by) }; };
export const unlink = (slot: SavedSlot, id: Id): void => { apiClient.draft = { ...apiClient.draft, saved: removeLink(apiClient.draft.saved, slot, id) }; };

/** The request's own copy: it sends the same, and later changes don't reach it. */
export function makeCopy(slot: SavedSlot, part: ApiSavedPart): void {
  const d = apiClient.draft;
  if (slot === 'headers') {
    const ids = d.saved?.headers ?? [];
    const later = ids.slice(ids.indexOf(part.id) + 1).map((id) => savedParts.byId.get(id)?.data.headers ?? []);
    const own = ownHeaders(d);
    apiClient.draft = { ...withHeaders(d, [...headersCopy(part.data.headers ?? [], [...later, own]), ...own]), saved: removeLink(d.saved, slot, part.id) };
  } else {
    const joined = joinScripts(part.name, { code: part.data.code ?? '', lang: part.data.lang }, script(d, slot));
    if (joined) apiClient.draft = { ...withScript(d, slot, joined), saved: removeLink(d.saved, slot, part.id) };
  }
}
/** Why a copy can't be made, else null: two programs don't become one text. */
export function copyProblem(slot: SavedSlot, part: ApiSavedPart): string | null {
  if (slot === 'headers' || joinScripts(part.name, { code: part.data.code ?? '', lang: part.data.lang }, script(apiClient.draft, slot))) return null;
  return 'The request has a script of its own here. Only two JavaScript scripts can become one; empty yours first.';
}
export function copyLogin(part: ApiSavedPart): void {
  const d = apiClient.draft;
  apiClient.draft = { ...d, auth: { ...(part.data.auth ?? { type: 'none' }) }, saved: withLogin(d.saved, null) };
}

export async function renamePart(part: ApiSavedPart): Promise<void> {
  const name = (await askName(part.kind, `Rename ${KIND_WORD[part.kind]}`, 'Rename', part.name, part.id))?.trim();
  if (!name || name === part.name) return;
  try {
    await savedParts.change(part, { name });
  } catch (e) {
    toastError(`Couldn’t rename the ${KIND_WORD[part.kind]}`, e);
  }
}

/** Delete one. Requests that use it are named first, and each keeps a copy. */
export async function removePart(part: ApiSavedPart): Promise<boolean> {
  const word = KIND_WORD[part.kind];
  try {
    const uses = await savedParts.uses(part.id), count = uses.requests.length + uses.hidden;
    const ok = await confirmer.ask(
      count
        ? `“${part.name}” is ${usedText(count)}:\n${namesText(uses.requests.map((r) => r.name), uses.hidden)}\n\nEach of them first gets its own copy, so what they send stays the same.`
        : `Delete the ${word} “${part.name}”? No saved request uses it.`,
      { title: `Delete ${word}?`, confirmLabel: count ? 'Copy and delete' : 'Delete', danger: true },
    );
    if (!ok) return false;
    await savedParts.remove(part.id, count > 0);
    toasts.success(`Deleted “${part.name}”`);
    return true;
  } catch (e) {
    toastError(`Couldn’t delete the ${word}`, e);
    if (e instanceof ApiError && e.status === 404) void savedParts.refresh();
    return false;
  }
}
