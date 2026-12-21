import { detectAndParse, type ImportedRequest } from '../../lib/api/importers';
import { sensitiveKey } from '../../lib/api/apiSecretShapes';
import type { ApiCollection, ApiRequest, ApiRequestExtras, UpsertApiRequestReq } from '../../lib/api/types';
import type { ApiClientStore } from '../../lib/stores/apiClient.svelte';
import { safeJsonParseObject } from '../../lib/safeJson';
import { lsGet, lsSet, lsRemove } from '../../lib/storage';

type Host = Pick<ApiClientStore, 'wsId' | 'saveCollection' | 'saveRequest' | 'tabs' | 'isDirty'>;
type File = { name: string; content: string };
type Snapshot = { collections: ApiCollection[]; requests: ApiRequest[] };
type Baseline = { id: string; hashes: Record<string, string> };
export type Resolutions = Record<string, 'local' | 'remote' | ''>;
export interface UpdateRow {
  label: string;
  action: 'Create' | 'Update' | 'Review' | 'Keep local' | 'Unchanged';
  changes: string[];
  conflicts: { key: string; field: string; local: string; remote: string }[];
  protected: boolean;
}

// Store only local IDs and one-way comparisons, never the files, endpoints,
// auth, scripts or body values. Keys include both the API home and repository.
async function fingerprint(value: unknown): Promise<string> {
  const text = JSON.stringify(value, (_key, v) => {
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      return Object.fromEntries(Object.keys(v).sort().map(key => [key, v[key]]));
    }
    return v;
  });
  const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, '0')).join('');
}

// Limit inline comparisons to safe metadata. Credentials, header values,
// generated tokens and payloads never appear in the conflict selector.
function describe(field: string, value: unknown): string {
  if (field === 'Name' || field === 'Method') return String(value);
  if (field === 'URL') return String(value).replace(/(\/\/)[^/?#]*@/g, '$1••••@').split(/[?#]/)[0];
  if (field === 'Body' && Array.isArray(value)) return String(value[0]).toUpperCase() + ' · ' + String(value[1]).length + ' characters';
  if (field === 'Authentication') return String((value as {type: string}).type);
  if (Array.isArray(value)) return value.map(r => r.key).join(', ') || 'Empty';
  return value ? 'Configured' : 'Empty';
}

type Fields = Record<string, unknown>;
function fields(r: ImportedRequest | ApiRequest): Fields {
  return {
    Name: r.name, Method: r.method, URL: r.url, Headers: r.headers, Query: r.query,
    Body: [r.body_mode, r.body], Authentication: r.auth, Scripts: r.extras?.scripts,
    Documentation: r.extras?.docs_md, Settings: r.extras?.settings, GraphQL: r.extras?.graphql_variables,
  };
}

function hasBindings(r: ApiRequest): boolean {
  return Object.values(r.auth).some(value => typeof value === 'object' && value?.$secret);
}

function requestPayload(remote: ImportedRequest, local: ApiRequest | undefined, parent: string, take: (key: string) => boolean): UpsertApiRequestReq {
  const use = (key: string) => !local || take(key) ? remote : local;
  const extras: ApiRequestExtras = { v: 1, ...local?.extras };
  for (const [label, key] of [
    ['Scripts', 'scripts'], ['Documentation', 'docs_md'], ['Settings', 'settings'], ['GraphQL', 'graphql_variables'],
    ['Authentication', 'auth_override'],
  ] as const) {
    if (!local || take(label)) Object.assign(extras, { [key]: remote.extras?.[key] });
  }
  const auth = { ...use('Authentication').auth };
  for (const [key, value] of Object.entries(auth)) {
    if (value === '{{otto:secret}}' || value === '***') Object.assign(auth, { [key]: '' });
  }
  return {
    name: use('Name').name, method: use('Method').method, url: use('URL').url,
    headers: use('Headers').headers, query: use('Query').query,
    body_mode: use('Body').body_mode, body: use('Body').body, auth,
    collection_id: local?.collection_id ?? parent, ssh_connection_id: local?.ssh_connection_id ?? null,
    extras: Object.values(extras).some(v => v !== undefined && v !== 1) ? extras : null,
  };
}

/** The plan owns the exact files reviewed. Never pull again on Apply. Missing
 * remote rows are retained. A local move stays in its current folder. */
export async function planGitUpdate(
  workspace: string, repo: string, files: File[], local: Snapshot,
) {
  if (!crypto.subtle) throw new Error('Open Otto on this Mac or over HTTPS to compare revisions.');
  const rows: UpdateRow[] = [];
  const warnings = new Set<string>();
  const jobs: ((host: Host, decisions: Resolutions) => Promise<void>)[] = [];
  const folders = new Map(local.collections.map(c => [c.id, c]));
  const requests = new Map(local.requests.map(r => [r.id, r]));
  const seen = new Set<string>();
  const watched = new Set<string>();
  const rev = (snapshot: Snapshot) => JSON.stringify([
    snapshot.collections.map(c => [c.id, c.name, c.parent_id]).sort(),
    snapshot.requests.map(r => [r.id, r.updated_at, r.collection_id]).sort(),
  ]);
  const before = rev(local);

  async function identity(kind: string, key: unknown) {
    const address = 'otto.api.sync.v1.' + await fingerprint([workspace, repo, kind, key]);
    if (seen.has(address)) throw new Error('Duplicate collection or request identity. Check the files before updating.');
    seen.add(address);
    const saved = lsGet(address);
    const previous = safeJsonParseObject<Baseline | null>(saved, null);
    if (saved && (!previous?.id || !previous.hashes)) throw new Error('The saved Git mapping is incomplete. Check local storage.');
    return { address, previous, saved };
  }

  async function stage(
    binding: Awaited<ReturnType<typeof identity>>, label: string, incoming: Fields, current: Fields | undefined,
    locked: string[], write: (host: Host, take: (field: string) => boolean) => Promise<string | undefined>,
  ) {
    const hashes: Record<string, string> = {};
    const row: UpdateRow = { label, action: 'Unchanged', changes: [], conflicts: [], protected: !!locked.length };
    const decisions = new Map<string, string>();
    let kept = false;
    const comparisons = await Promise.all(Object.keys(incoming).map(async field => {
      const [value, existing] = await Promise.all([
        fingerprint(incoming[field] ?? null), current && fingerprint(current[field] ?? null),
      ]);
      return { field, value, existing };
    }));
    for (const { field, value, existing } of comparisons) {
      hashes[field] = value;
      if (!current) continue;
      if (existing === value) continue;
      const base = binding.previous?.hashes[field];
      if (locked.includes(field) || value === base) { kept = true; continue; }
      if (existing === base) row.changes.push(field);
      else {
        const key = binding.address + '.' + field;
        row.conflicts.push({ key, field, local: describe(field, current[field]), remote: describe(field, incoming[field]) });
        decisions.set(field, key);
      }
    }
    row.action = !current ? 'Create' : row.conflicts.length ? 'Review' : row.changes.length ? 'Update' : kept ? 'Keep local' : 'Unchanged';
    rows.push(row);
    jobs.push(async (host, choices) => {
      if (lsGet(binding.address) !== binding.saved) throw new Error('Another update finished. Review the changes again.');
      const take = (field: string) => !current || row.changes.includes(field) || choices[decisions.get(field) ?? ''] === 'remote';
      const id = await write(host, take);
      if (!id) throw new Error(`Couldn’t save “${label}”. Review the changes again to resume.`);
      const value = JSON.stringify({ id, hashes });
      if (value === binding.saved) return;
      lsSet(binding.address, value);
      if (lsGet(binding.address) !== value) throw new Error('Couldn’t store the Git mapping. Check storage before retrying.');
    });
  }

  for (const file of files) {
    const doc = detectAndParse(file.content, file.name);
    if (doc.format !== 'postman') { warnings.add(`Skipped ${file.name}. Update requires a Postman collection.`); continue; }
    const source = doc.sourceId || file.name;
    if (!doc.sourceId) warnings.add('Collections without IDs are matched by filename on this device.');
    for (const warning of doc.warnings ?? []) warnings.add(warning);
    type Folder = { id?: string };
    const tree = new Map<string, Folder>();
    for (const r of doc.requests) {
      let parent: Folder | undefined;
      for (let depth = 0; depth <= r.folderPath.length; depth++) {
        const names = r.folderPath.slice(0, depth);
        const sourceId = depth === 0 ? doc.sourceId : r.folderIds?.[depth - 1];
        const key = JSON.stringify(sourceId ? ['id', sourceId] : ['path', names]);
        let node = tree.get(key);
        if (!node) {
          const binding = await identity('folder', [source, key]);
          const stored = folders.get(binding.previous?.id ?? sourceId ?? '');
          const ancestor = parent;
          if (stored && stored.parent_id !== (ancestor?.id ?? null)) throw new Error('A folder moved. Review the local tree before updating.');
          const folder: Folder = { id: stored?.id };
          const name = names.at(-1) ?? doc.name;
          await stage(binding, [doc.name, ...names].join(' / '), { Name: name }, stored && { Name: stored.name }, [], async (host, take) => {
            if (take('Name')) {
              const saved = await host.saveCollection({ name, parent_id: ancestor?.id ?? null }, stored?.id, workspace);
              folder.id = saved?.id;
            }
            return folder.id;
          });
          node = folder;
          tree.set(key, node);
        }
        parent = node;
      }
      if (!r.sourceId) warnings.add('Requests without IDs use folder and name. A rename creates a new request.');
      const binding = await identity('request', [source, r.sourceId || [...r.folderPath, r.name]]);
      const stored = requests.get(binding.previous?.id ?? r.sourceId ?? '');
      if (stored && !binding.previous && (!parent?.id || stored.collection_id !== parent.id)) {
        throw new Error('This request identity belongs to a different folder. Check the export before updating.');
      }
      if (stored) watched.add(stored.id);
      const locked: string[] = [];
      if (stored && hasBindings(stored)) locked.push('Authentication');
      if (stored?.headers.some(h => sensitiveKey(h.key))) locked.push('Headers');
      if (stored?.query.some(q => sensitiveKey(q.key))) locked.push('Query');
      const label = [doc.name, ...r.folderPath, r.name].join(' / ');
      if (r.notes?.length) for (const note of r.notes) warnings.add(note);
      await stage(binding, label, fields(r), stored && fields(stored), locked, async (host, take) => {
        if (stored && !Object.keys(fields(r)).some(take)) return stored.id;
        if (!parent?.id) throw new Error('Destination folder unavailable. Review the changes again.');
        const payload = requestPayload(r, stored, parent.id, take);
        return (await host.saveRequest(payload, stored?.id))?.id;
      });
    }
  }
  return {
    rows, warnings: [...warnings], workspace, repo,
    async apply(host: Host, choices: Resolutions, snapshot: Snapshot) {
      if (rows.some(row => row.conflicts.some(c => !['local', 'remote'].includes(choices[c.key])))) {
        throw new Error('Choose which version to keep for every conflict.');
      }
      if (before !== rev(snapshot)) throw new Error('Local collections changed. Review the changes again.');
      if (host.tabs.some(tab => tab.requestId && watched.has(tab.requestId) && host.isDirty(tab))) {
        throw new Error('Save or close edited request tabs, then review the changes again.');
      }
      // Fail closed before the first create if this browser blocks storage.
      const probe = 'otto.api.sync.probe.' + await fingerprint([workspace, repo]);
      lsSet(probe, 'available');
      if (lsGet(probe) !== 'available') throw new Error('Allow local storage to track collection identities.');
      lsRemove(probe);
      for (const job of jobs) {
        if (host.wsId() !== workspace) throw new Error('The API workspace changed. Review the changes again.');
        await job(host, choices);
      }
    },
  };
}
export type GitUpdatePlan = Awaited<ReturnType<typeof planGitUpdate>>;
