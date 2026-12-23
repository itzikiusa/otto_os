// The API client's bulk collection sync: import a file or a parsed document
// (collection tree or Postman environment), the one-shot Postman account sync,
// and git pull / push of collection files. Split out of apiClient.svelte.ts
// (arch-6-03); the store forwards every public name. Nothing here holds state:
// every write goes through the store's own save/load methods, so the tree and
// the publication-ownership rules stay in one place.

import { api } from '../../api/client';
import { toasts } from '../../toast.svelte';
import { loadErrorText } from '../../loadError';
import { plural } from '../../plural';
import { exportNote } from '../../api/scriptLangs';
import { ws } from '../workspace.svelte';
import type { ApiCollection, ApiRequest, Id, UpsertApiRequestReq } from '../../api/types';
import type { ImportedCollection, ImportedDoc, ImportedEnvironment } from '../../api/importers';
import type { ApiClientStore } from '../apiClient.svelte';
import { savedAccess } from './savedAccess.svelte';

/** The store members this part reads and calls (its whole contract with the façade). */
export type CollectionsSyncHost = Pick<
  ApiClientStore,
  | 'base'
  | 'bulkWrites'
  | 'collections'
  | 'invalidateWorkspace'
  | 'loadCollections'
  | 'loadRequests'
  | 'saveCollection'
  | 'saveEnvironment'
  | 'workspaceOwner'
  | 'wsId'
>;

export interface PostmanSyncSummary {
  ok: boolean;
  cols: number;
  envs: number;
  failed: { name: string; error: string }[];
}

const IMPORT_CONCURRENCY = 6;
/** The readers and writers of other tools' files, downloaded on the first
 *  import or export. Callers pin their workspace before they await it. */
const importers = () => import('../../api/importers');
const ALREADY_EXISTS_RE = /already exists/i;
const NOTHING_TO_COMMIT_RE = /nothing to commit|no changes|working tree clean/i;

export class ApiCollectionsSync {
  constructor(private readonly host: CollectionsSyncHost) {}

  /** Folder deletion orphans requests throughout the subtree. */
  removedFolders(id: Id): Set<Id> {
    const children = new Map<Id, Id[]>();
    for (const folder of this.host.collections) {
      if (!folder.parent_id) continue;
      if (!children.has(folder.parent_id)) children.set(folder.parent_id, []);
      children.get(folder.parent_id)!.push(folder.id);
    }
    const removed = new Set([id]);
    for (const parent of removed) for (const child of children.get(parent) ?? []) removed.add(child);
    return removed;
  }

  /** A file's text as something to save. The daemon reads OpenAPI and Swagger. */
  private async readFile(text: string, name: string, wid: Id | null): Promise<ImportedDoc> {
    return (await importers()).detectAndParse(text, name, wid
      ? (openapi) => api.post<ImportedCollection>(`/workspaces/${encodeURIComponent(wid)}/api-client/import-openapi`, { text: openapi })
      : undefined);
  }

  /** File reads outlive the import sheet; keep their destination workspace. */
  async importFile(file: Pick<File, 'name' | 'text'>): Promise<void> {
    const current = this.host.workspaceOwner();
    const targetWid = this.host.wsId();
    try {
      const parsed = await this.readFile(await file.text(), file.name, targetWid);
      if (current() && targetWid) await this.importParsed(parsed, false, targetWid);
    } catch (error) {
      if (current()) toasts.error('Couldn’t import the file', loadErrorText(error));
    }
  }

  /** Create a collection (+ nested folders + requests) from an imported doc.
   *  A Postman ENVIRONMENT export routes to {@link importEnvironment} instead.
   *  `quiet` suppresses the per-item success toast (bulk account sync).
   *  `targetWorkspaceId` pins every write to the workspace captured at start so
   *  switching workspaces mid-import never writes into the wrong one (UX #69/#70). */
  async importParsed(
    parsed: ImportedDoc,
    quiet = false,
    targetWorkspaceId?: Id,
  ): Promise<{ created: boolean; failed: number }> {
    const targetWid = targetWorkspaceId ?? this.host.wsId();
    if (!targetWid) return { created: false, failed: 0 };
    if (this.host.wsId() === targetWid && ws.myRole === 'viewer') {
      toasts.error('Read-only', 'You have viewer access to this workspace');
      return { created: false, failed: 0 };
    }
    if (parsed.format === 'postman-env') {
      return { created: await this.importEnvironment(parsed, quiet, targetWid), failed: 0 };
    }
    const base = `/workspaces/${encodeURIComponent(targetWid)}/api-client`;
    const root = await this.host.saveCollection({ name: parsed.name, parent_id: null }, undefined, targetWid);
    if (!root) return { created: false, failed: 0 };
    // Create unique folders sequentially in tree order so parents exist before
    // children, then import requests through a bounded concurrency pool of 6
    // (one reload at the end; one summary toast on errors).
    const folderCache = new Map<string, Id>();
    let failed = 0;
    let firstError = '';
    const note = (e: unknown): void => { failed++; firstError ||= loadErrorText(e); };
    // Our own N creates echo back as N `api_client_changed` events: the one
    // reload below covers them (see noteClientChanged).
    this.host.bulkWrites++;
    try {
      const resolvedParents = new Array<Id | null>(parsed.requests.length).fill(null);
      requests: for (let i = 0; i < parsed.requests.length; i++) {
        const req = parsed.requests[i];
        let parentId: Id = root.id;
        const path: string[] = [];
        for (const folder of req.folderPath) {
          path.push(folder);
          const pathKey = JSON.stringify(path);
          if (!folderCache.has(pathKey)) {
            try {
              folderCache.set(pathKey, (await api.post<ApiCollection>(`${base}/collections`, { name: folder, parent_id: parentId })).id);
            } catch (e) {
              // A failed ancestor must never flatten children into its parent.
              note(e);
              continue requests;
            }
          }
          parentId = folderCache.get(pathKey)!;
        }
        resolvedParents[i] = parentId;
      }

      let cursor = 0;
      const workerCount = Math.min(IMPORT_CONCURRENCY, parsed.requests.length);
      const workers = Array.from({ length: workerCount }, async () => {
        while (cursor < parsed.requests.length) {
          const idx = cursor++;
          const req = parsed.requests[idx];
          const parentId = resolvedParents[idx];
          if (!parentId) continue;
          try {
            await api.post<ApiRequest>(`${base}/requests`, {
              collection_id: parentId, name: req.name, method: req.method, url: req.url,
              headers: req.headers, query: req.query, body_mode: req.body_mode, body: req.body, auth: req.auth,
              extras: req.extras ?? null,
            } satisfies UpsertApiRequestReq);
          } catch (e) { note(e); }
        }
      });
      await Promise.all(workers);
    } finally {
      if (this.host.wsId() === targetWid) {
        await Promise.all([this.host.loadCollections(), this.host.loadRequests()]);
      } else {
        this.host.invalidateWorkspace(targetWid);
      }
      this.host.bulkWrites--;
    }
    if (failed > 0) {
      toasts.error(`Couldn’t import ${plural(failed, 'item')} of “${parsed.name}”`, firstError);
    }
    if (!quiet && !failed) {
      toasts.success('Imported', `${parsed.name} · ${parsed.requests.length} request(s) (${parsed.format})`);
    }
    return { created: true, failed };
  }

  /** Import a Postman environment export as a new API environment. True when
   *  the environment was saved (a failure is already toasted). */
  async importEnvironment(env: ImportedEnvironment, quiet = false, targetWorkspaceId?: Id): Promise<boolean> {
    const targetWid = targetWorkspaceId ?? this.host.wsId();
    if (!targetWid) return false;
    // Secret variables go to the Keychain (write-only `secret_values`), never
    // into the environment row.
    const { environmentUpsertFor } = await importers();
    const saved = await this.host.saveEnvironment(environmentUpsertFor(env), undefined, targetWid);
    if (saved && !quiet) {
      const secrets = env.secretKeys?.length ?? 0;
      toasts.success(
        'Environment imported',
        `${env.name} · ${Object.keys(env.variables).length} variable(s)${secrets ? `, ${secrets} kept in the Keychain` : ''}`,
      );
    }
    return saved != null;
  }

  /** Detailed Postman account sync returning partial-failure details so the
   *  Import modal can stay open on partial failure and offer Retry failed. */
  async postmanSyncDetailed(apiKey: string, remember: boolean, targetWorkspaceId?: Id): Promise<PostmanSyncSummary> {
    const targetWid = targetWorkspaceId ?? this.host.wsId();
    if (!targetWid) return { ok: false, cols: 0, envs: 0, failed: [] };
    const base = `/workspaces/${encodeURIComponent(targetWid)}/api-client`;
    let res: {
      collections: unknown[];
      environments: { name?: string }[];
      failed: { name: string; error: string }[];
    };
    try {
      res = await api.post(`${base}/postman/sync`, {
        api_key: apiKey || null,
        remember,
      });
    } catch (e) {
      const err = loadErrorText(e);
      toasts.error('Couldn’t sync with Postman', err);
      return { ok: false, cols: 0, envs: 0, failed: [{ name: 'Postman API', error: err }] };
    }
    let cols = 0;
    let envs = 0;
    const failed = [...res.failed];
    const read = async (doc: Record<string, unknown>, name: string) => (await importers()).detectAndParse(doc, name);
    for (const doc of res.collections) {
      const name =
        (doc as { info?: { name?: string } }).info?.name ?? 'collection';
      try {
        // Pass pre-parsed object directly into detectAndParse (no stringify→parse round-trip).
        const parsed = await read(doc as Record<string, unknown>, 'postman.json');
        const out = await this.importParsed(parsed, true, targetWid);
        if (out.created) cols++;
        else failed.push({ name, error: 'The collection couldn’t be saved.' });
        if (out.failed > 0) failed.push({ name, error: `${plural(out.failed, 'item')} couldn’t be imported.` });
      } catch (e) {
        failed.push({ name, error: loadErrorText(e) });
      }
    }
    for (const env of res.environments) {
      try {
        const { created } = await this.importParsed(
          await read(env as Record<string, unknown>, 'postman_environment.json'),
          true,
          targetWid,
        );
        if (created) envs++;
        else failed.push({ name: env.name ?? 'environment', error: 'The environment couldn’t be saved.' });
      } catch (e) {
        failed.push({ name: env.name ?? 'environment', error: loadErrorText(e) });
      }
    }
    if (failed.length === 0) {
      toasts.success(
        'Postman sync complete',
        `${cols} collection(s), ${envs} environment(s) imported`,
      );
    } else {
      toasts.info(
        'Postman sync finished with warnings',
        `${cols} collection(s), ${envs} environment(s) imported · ${plural(failed.length, 'issue')}`,
      );
    }
    return { ok: true, cols, envs, failed };
  }

  /** One-shot Postman ACCOUNT sync: the daemon fetches every collection +
   *  environment via the Postman API (api.getpostman.com) and this imports
   *  them all through the normal import pipeline — no per-collection manual
   *  export. Returns true when the sync call itself succeeded. */
  async postmanSync(apiKey: string, remember: boolean, targetWorkspaceId?: Id): Promise<boolean> {
    return (await this.postmanSyncDetailed(apiKey, remember, targetWorkspaceId)).ok;
  }

  /** Pull Postman collection files from a connected git repo and import them. */
  async gitPullCollections(repoId: Id, targetWorkspaceId?: Id): Promise<void> {
    const targetWid = targetWorkspaceId ?? this.host.wsId();
    if (!targetWid) throw new Error('No workspace selected.');
    const res = await api.post<{ files: { name: string; content: string }[] }>(`/repos/${encodeURIComponent(repoId)}/api-collections/pull`, {});
    // Three different outcomes, reported separately: a file that isn't a
    // collection (parse error) is SKIPPED; one whose save failed (API error,
    // read-only — importParsed already toasted the cause) FAILED; only a
    // created root counts as imported.
    // A reader that didn't download is an error to retry, not a skipped file.
    await importers();
    let imported = 0;
    let skipped = 0;
    let failed = 0;
    for (const f of res.files) {
      let doc: ImportedDoc;
      try {
        doc = await this.readFile(f.content, f.name, targetWid);
      } catch {
        skipped++;
        continue;
      }
      try {
        const result = await this.importParsed(doc, false, targetWid);
        if (result.created && !result.failed) imported++;
        else failed++;
      } catch {
        failed++;
      }
    }
    const skippedNote = skipped > 0 ? `${plural(skipped, 'file')} skipped (not a collection)` : '';
    if (imported > 0) {
      toasts.success('Pulled from git', [plural(imported, 'collection file'), skippedNote].filter(Boolean).join(' · '));
    } else if (failed === 0) {
      toasts.info('Nothing imported from git', skippedNote || 'The repo has no collection files.');
    }
    if (failed > 0) {
      // Surface the failure so GitSyncDialog stays open with an inline Retry (UX #85).
      const msg = `Couldn’t import ${plural(failed, 'collection file')} from git${imported === 0 && skippedNote ? ` (${skippedNote})` : ''}.`;
      toasts.error(`Couldn’t import ${plural(failed, 'collection file')} from git`, imported === 0 ? skippedNote || undefined : undefined);
      throw new Error(msg);
    }
  }

  /** Export all root collections to Postman files and push them to a git repo.
   *  Handles clean retries after a local branch/commit already landed (UX #78). */
  async gitPushCollections(
    repoId: Id,
    message: string,
    branch: string | null,
    targetWorkspaceId?: Id,
  ): Promise<boolean> {
    const targetWid = targetWorkspaceId ?? this.host.wsId();
    const base = targetWid ? `/workspaces/${encodeURIComponent(targetWid)}/api-client` : null;
    const collections = this.host.collections;
    const roots = collections.filter((c) => (c.parent_id ?? null) === null);
    if (!base || roots.length === 0) {
      toasts.error('Nothing to push', 'No collections to export.');
      return false;
    }
    try {
      // Export needs bodies/scripts: the one action that reads every full row.
      const full = await savedAccess.written(await api.get<ApiRequest[]>(`${base}/requests`));
      // Stable unique filenames: collections whose names sanitize to the same
      // slug (e.g. "My API" vs "My/API") disambiguate via their id prefix so
      // they never overwrite each other in the git repo (UX #86).
      const { collectionToPostman } = await importers();
      const usedNames = new Set<string>();
      const files = roots.map((c) => {
        const rawSlug = c.name.replace(/[^\w.-]+/g, '_').replace(/^[._]+|[._]+$/g, '');
        const baseSlug = rawSlug || `collection_${c.id.slice(0, 8)}`;
        let candidate = `${baseSlug}.postman_collection.json`;
        if (usedNames.has(candidate.toLowerCase())) {
          candidate = `${baseSlug}_${c.id.slice(0, 8)}.postman_collection.json`;
          let suffix = 2;
          while (usedNames.has(candidate.toLowerCase())) {
            candidate = `${baseSlug}_${c.id.slice(0, 8)}_${suffix++}.postman_collection.json`;
          }
        }
        usedNames.add(candidate.toLowerCase());
        return {
          name: candidate,
          content: JSON.stringify(collectionToPostman(c.id, collections, full), null, 2),
        };
      });
      const commitMessage = message || 'Update API collections';
      const targetBranch = branch || null;
      let res: { commit?: string; files?: number };
      try {
        res = await api.post<{ commit?: string; files?: number }>(`/repos/${encodeURIComponent(repoId)}/api-collections/push`, {
          files, message: commitMessage, branch: targetBranch,
        });
      } catch (e) {
        const errText = loadErrorText(e);
        if (targetBranch && ALREADY_EXISTS_RE.test(errText)) {
          // Previous attempt created the branch locally before push failed:
          // check out the existing branch and retry writing/pushing onto it.
          await api.post(`/repos/${encodeURIComponent(repoId)}/checkout`, { branch: targetBranch, create: false });
          try {
            res = await api.post<{ commit?: string; files?: number }>(`/repos/${encodeURIComponent(repoId)}/api-collections/push`, {
              files, message: commitMessage, branch: null,
            });
          } catch (retryErr) {
            if (!NOTHING_TO_COMMIT_RE.test(loadErrorText(retryErr))) throw retryErr;
            await api.post(`/repos/${encodeURIComponent(repoId)}/push`, { branch: targetBranch });
            res = { files: files.length };
          }
        } else if (NOTHING_TO_COMMIT_RE.test(errText)) {
          // Previous attempt already committed identical files locally; just push.
          await api.post(`/repos/${encodeURIComponent(repoId)}/push`, { branch: targetBranch });
          res = { files: files.length };
        } else {
          throw e;
        }
      }
      const fileCount = res.files ?? files.length;
      const shaSuffix = res.commit ? ` · ${res.commit.slice(0, 8)}` : '';
      const note = exportNote(full);
      toasts.success('Pushed to git', `${fileCount} file(s)${shaSuffix}${note ? `. ${note}` : ''}`);
      return true;
    } catch (e) {
      toasts.error('Couldn’t git push', loadErrorText(e));
      return false;
    }
  }
}
