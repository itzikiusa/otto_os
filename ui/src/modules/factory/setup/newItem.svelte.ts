// The New work item form's state, one per workspace. It lives outside the
// page, so looking something up elsewhere (or making a new flow) loses
// nothing; Create or "Clear the form" empties it.
import { listFactoryRepos } from '../../../lib/api/factory';
import type { FactoryDraft } from '../../../lib/stores/factoryDraft.svelte';
import { safeJsonParse } from '../../../lib/safeJson';
import { lsGet, lsSet } from '../../../lib/storage';
import { emptyForm, type NewItemForm } from './newItemModel';
import { folderName, type RepoChoice } from './pickerModel';

const forms = new Map<string, NewItemForm>();
const lastKey = (wid: string): string => `otto.factory.lastRepo.${wid}`;

/** The form of `wid` (made on first use), as deep state. */
export function formFor(wid: string): NewItemForm {
  let f = forms.get(wid);
  if (!f) {
    const made = $state(emptyForm());
    forms.set(wid, (f = made));
  }
  return f;
}
export function clearForm(wid: string): void {
  const f = formFor(wid);
  Object.assign(f, emptyForm(), { repo: f.repo });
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
async function choiceFor(wid: string, path: string): Promise<RepoChoice> {
  const plain = { id: null, name: folderName(path), path, here: false };
  try {
    const hit = (await listFactoryRepos(wid, { q: path, limit: 20 })).repos.find((r) => r.path === path);
    return hit ? { id: hit.id, name: hit.name, path: hit.path, here: hit.source === 'workspace' } : plain;
  } catch {
    return plain;
  }
}

/** Start on a repository: the last one used (while it is still there), else this workspace's most recent. */
export async function pickFirstRepo(wid: string): Promise<void> {
  const f = formFor(wid);
  if (f.repo) return;
  const last = lastRepo(wid);
  const first = last
    ? await choiceFor(wid, last.path)
    : await listFactoryRepos(wid).then(
        ({ repos }) => {
          // The most recent one of THIS workspace: never another team's by surprise.
          const r = repos.find((x) => x.source === 'workspace');
          return r ? { id: r.id, name: r.name, path: r.path, here: true } : null;
        },
        () => null,
      );
  if (!f.repo && first) f.repo = first;
}

/** Fill the form from another page's hand-over ("Send to Factory"). */
export async function takeDraft(wid: string, d: FactoryDraft): Promise<void> {
  const f = formFor(wid);
  Object.assign(f, emptyForm(), { request: d.request, attachments: d.attachments ?? [], skills: d.skills ?? [], flowId: d.flow_id ?? null });
  if (d.folder) f.repo = await choiceFor(wid, d.folder);
}
