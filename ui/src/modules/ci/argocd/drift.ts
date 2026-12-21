import { resourceId } from './deployment.ts';
import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import type { ArgoCdDiffItem } from '../../../lib/api/types/argocd.ts';

type Obj = Record<string, unknown>;
const record = (v:unknown): v is Obj => !!v && typeof v === 'object' && !Array.isArray(v);
function normalize(v: Obj, exclude: boolean) {
  if (!exclude) return;
  delete v.status;
  if (record(v.metadata)) {
    for (const key of ['uid','generation','managedFields','resourceVersion','creationTimestamp']) delete v.metadata[key];
  }
}
function diffPaths(before: unknown, after: unknown, out: string[], path = '', depth = 0) {
  if (before === after || out.length >= 50) return;
  if (depth < 30 && record(before) && record(after)) {
    for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
      diffPaths(before[key],after[key],out,path+'/'+key.replaceAll('~','~0').replaceAll('/','~1'),depth+1);
      if (out.length >= 50) break;
    }
  } else if (depth >= 30 || JSON.stringify(before) !== JSON.stringify(after)) out.push(path || '/');
}

// Restrict attribution to changed paths owned by an interactive kubectl
// manager. A manager name alone does not identify the person behind it.
function edits(meta: unknown, paths: string[]) {
  if (!record(meta) || !Array.isArray(meta.managedFields)) return [];
  const results = new Set<string>();
  for (const entry of meta.managedFields) {
    if (!record(entry) || typeof entry.manager !== 'string' ||
      !/^kubectl-(edit|patch|set|scale|rollout)$/.test(entry.manager)) continue;
    for (const path of paths) {
      let value = entry.fieldsV1;
      for (const key of path.slice(1).split('/')) {
        if (!record(value)) { value = undefined; break; }
        value = value['f:' + key.replaceAll('~1','/').replaceAll('~0','~')];
      }
      if (record(value)) results.add(entry.manager + ' · ' + path);
    }
  }
  return [...results];
}

export function drift(items: readonly ArgoCdDiffItem[], exclude: boolean) {
  return items.map(d => {
    const live = safeJsonParseObject<Obj|null>(d.live, null);
    const desired = safeJsonParseObject<Obj|null>(d.desired, null);
    const meta = desired?.metadata ?? live?.metadata;
    const annotations = record(meta) && record(meta.annotations) ? meta.annotations : {};
    const template = annotations['otto.dev/template'] ?? annotations['config.kubernetes.io/origin'];
    const source = typeof template === 'string' ? template.slice(0,180) : 'Template unknown';
    const paths: string[] = [];
    const owners = live?.metadata && record(live.metadata) ? {managedFields:live.metadata.managedFields} : undefined;
    if (live && desired) {
      normalize(live,exclude);
      normalize(desired,exclude);
      diffPaths(live,desired,paths);
    }
    return {...d, key:resourceId(d), source, paths, manual:edits(owners,paths), modified: live && desired ? !!paths.length : d.modified,
      live: live ? JSON.stringify(live) : d.live, desired: desired ? JSON.stringify(desired) : d.desired};
  }).sort((a,b) => a.source.localeCompare(b.source) || Number(b.modified) - Number(a.modified));
}
