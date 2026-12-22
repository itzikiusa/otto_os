// The New work item form's state, one per workspace. It lives outside the
// page, so looking something up elsewhere (or making a new flow) loses
// nothing, and a copy in this browser's storage brings it back after a
// reload. Create or "Clear the form" empties both.
import { api } from '../../../lib/api/client';
import { listFactoryRepos } from '../../../lib/api/factory';
import { getFlowRun } from '../../../lib/api/thread-flows';
import { checkPath, pathProblem } from '../../../lib/folderPath';
import { flowRunOfPath, isOttoWorktree } from '../../../lib/flowWorktree';
import { shortenHomePath } from '../../../lib/homePath';
import type { FactoryDraft } from '../../../lib/stores/factoryDraft.svelte';
import { safeJsonParse } from '../../../lib/safeJson';
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import { auth } from '../../../lib/stores/auth.svelte';
import { emptyForm, packForm, unpackForm, type NewItemForm } from './newItemModel';
import { folderName, type RepoChoice } from './pickerModel';

const forms = new Map<string, NewItemForm>();
const lastKey = (wid: string): string => `otto.factory.lastRepo.${wid}`;

const draftKey = (wid: string): string => `otto.factory.newItem.${auth.me?.id ?? 'anonymous'}.${wid}`;
const lost = new Map<string, Lost>();

/** What a filled form could not hold: over a reload, or copied from another item. */
export interface Lost { items: string[]; copied: boolean }

/** Keep the form of `wid` as it is now. Call from an effect: it reads every field. */
export function keepForm(wid: string): void {
  const raw = packForm(formFor(wid));
  if (raw === null) lsRemove(draftKey(wid));
  else lsSet(draftKey(wid), raw);
}
/** What the form could not bring along (once). */
export function takeLost(wid: string): Lost | null {
  formFor(wid);
  const l = lost.get(wid) ?? null;
  lost.delete(wid);
  return l;
}

/** Fill the form of `wid`; `missing` is what could not come along (said on the page). */
export function fillForm(wid: string, form: NewItemForm, missing: string[]): void {
  Object.assign(formFor(wid), form);
  if (missing.length) lost.set(wid, { items: missing, copied: true });
  else lost.delete(wid);
}

/** The form of `wid` (made on first use), as deep state. */
export function formFor(wid: string): NewItemForm {
  let f = forms.get(wid);
  if (!f) {
    const kept = unpackForm(lsGet(draftKey(wid)));
    if (kept?.lost.length) lost.set(wid, { items: kept.lost, copied: false });
    const made = $state(kept?.form ?? emptyForm());
    forms.set(wid, (f = made));
  }
  return f;
}
export function clearForm(wid: string): void {
  const f = formFor(wid);
  Object.assign(f, emptyForm(), { repo: f.repo });
  lsRemove(draftKey(wid));
}

export function rememberRepo(wid: string, repo: RepoChoice): void {
  lsSet(lastKey(wid), JSON.stringify(repo));
}
/** The last repository used here. */
function lastRepo(wid: string): RepoChoice | null {
  const r = safeJsonParse<Partial<RepoChoice> | null>(lsGet(lastKey(wid)), null);
  return r && typeof r.path === 'string' && typeof r.name === 'string' ? { id: typeof r.id === 'string' ? r.id : null, name: r.name, path: r.path, here: r.here === true } : null;
}

/** A folder as the picker would list it: its repository when there is one. */
export async function choiceFor(wid: string, path: string): Promise<RepoChoice> {
  const plain = { id: null, name: folderName(path), path, here: false };
  try {
    const hit = (await listFactoryRepos(wid, { q: path, limit: 20 })).repos.find((r) => r.path === path);
    return hit ? { id: hit.id, name: hit.name, path: hit.path, here: hit.source === 'workspace' } : plain;
  } catch {
    return plain;
  }
}

/** Why `path` can't be worked in, or null; a check that failed says nothing. */
async function folderProblem(path: string): Promise<string | null> {
  const at = await checkPath(path, (url) => api.get(url));
  return at.state === 'missing' || at.state === 'file' || at.state === 'denied' ? pathProblem(at) : null;
}

/** Start on a repository: the last one used (while it is still there), else this workspace's most recent. */
export async function pickFirstRepo(wid: string): Promise<void> {
  const f = formFor(wid);
  if (f.repo) return;
  const last = lastRepo(wid);
  const first = last && !isOttoWorktree(last.path) && !(await folderProblem(last.path))
    ? await choiceFor(wid, last.path)
    : await listFactoryRepos(wid).then(
        ({ repos }) => {
          // The most recent one of THIS workspace: never another team's by surprise.
          const r = repos.find((x) => x.source === 'workspace' && !isOttoWorktree(x.path));
          return r ? { id: r.id, name: r.name, path: r.path, here: true } : null;
        },
        () => null,
      );
  if (!f.repo && first) f.repo = first;
}

/** Fill the form from another page's hand-over ("Send to Factory"). An agent's
 *  own work folder stands for the repository its run works on. Returns why the
 *  folder could not be taken over (the field then stays empty), or null. */
export async function takeDraft(wid: string, d: FactoryDraft): Promise<string | null> {
  const f = formFor(wid);
  Object.assign(f, emptyForm(), { request: d.request, attachments: d.attachments ?? [], skills: d.skills ?? [], flowId: d.flow_id ?? null });
  if (!d.folder) {
    await pickFirstRepo(wid);
    return null;
  }
  const run = flowRunOfPath(d.folder);
  const folder = run ? await getFlowRun(run).then((s) => s.run.cwd, () => null) : d.folder;
  if (!folder || isOttoWorktree(folder)) return 'This came from a folder Otto made for a run, and its repository is not known any more. Choose a repository.';
  if (await folderProblem(folder)) return `The folder this came from can’t be used any more: ${shortenHomePath(folder)}. Choose a repository.`;
  f.repo = await choiceFor(wid, folder);
  return null;
}
