// Immutable snapshot tables and exact/prefix/trigram inverted-index query primitives
// for the large-repository warm symbol index (`ideWarmSymbolIndex.ts`, OT-16.03).
// Pure TypeScript (no Svelte runes) so both the IDE UI and `node --test` share it.

import type { IdeSymbolNode } from '../store/ideTypes.ts';

export interface WarmIndexedFile {
  path: string;
  relPath?: string;
  rev?: number;
  language?: string | null;
}

export interface WarmIndexedSymbol {
  name: string;
  path: string;
  line: number;
  column?: number;
  kind?: string | null;
  container?: string | null;
  preview?: string;
}

export interface WarmIndexSnapshot {
  readonly generation: number;
  readonly rootKey: string;
  readonly builtAt: number;
  readonly filePaths: readonly string[];
  readonly fileNames: readonly string[];
  readonly fileNamesLower: readonly string[];
  readonly filePathsLower: readonly string[];
  readonly fileRevs: readonly number[];
  readonly filePathToId: ReadonlyMap<string, number>;
  readonly symNames: readonly string[];
  readonly symNamesLower: readonly string[];
  readonly symFileIds: Int32Array;
  readonly symLines: Int32Array;
  readonly symCols: Int32Array;
  readonly symKinds: readonly string[];
  readonly symContainers: readonly (string | null)[];
  readonly symPreviews: readonly string[];
  readonly symExact: ReadonlyMap<string, number[]>;
  readonly symPrefix2: ReadonlyMap<string, number[]>;
  readonly symTrigrams: ReadonlyMap<string, number[]>;
  readonly fileExact: ReadonlyMap<string, number[]>;
  readonly filePrefix2: ReadonlyMap<string, number[]>;
  readonly fileTrigrams: ReadonlyMap<string, number[]>;
}

export function basenameOf(p: string): string {
  const clean = p.endsWith('/') ? p.slice(0, -1) : p;
  const idx = Math.max(clean.lastIndexOf('/'), clean.lastIndexOf('\\'));
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

export function normalizePathKey(p: string): string {
  return p.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
}

export function isWithinScope(pathLower: string, scopeLower: string): boolean {
  return pathLower === scopeLower || pathLower.startsWith(`${scopeLower}/`);
}

function pushPosting(map: Map<string, number[]>, key: string, id: number): void {
  let list = map.get(key);
  if (!list) {
    list = [id];
    map.set(key, list);
  } else if (list[list.length - 1] !== id) {
    list.push(id);
  }
}

function indexTrigrams(map: Map<string, number[]>, lower: string, id: number): void {
  const len = lower.length;
  if (len < 3) return;
  for (let i = 0; i <= len - 3; i++) {
    pushPosting(map, lower.slice(i, i + 3), id);
  }
}

export function createEmptySnapshot(rootKey: string, generation = 0): WarmIndexSnapshot {
  return {
    generation,
    rootKey,
    builtAt: Date.now(),
    filePaths: [],
    fileNames: [],
    fileNamesLower: [],
    filePathsLower: [],
    fileRevs: [],
    filePathToId: new Map(),
    symNames: [],
    symNamesLower: [],
    symFileIds: new Int32Array(0),
    symLines: new Int32Array(0),
    symCols: new Int32Array(0),
    symKinds: [],
    symContainers: [],
    symPreviews: [],
    symExact: new Map(),
    symPrefix2: new Map(),
    symTrigrams: new Map(),
    fileExact: new Map(),
    filePrefix2: new Map(),
    fileTrigrams: new Map(),
  };
}

/** Build a complete immutable snapshot from dense file and symbol tables. */
export function buildWarmIndexSnapshot(
  rootKey: string,
  generation: number,
  files: readonly WarmIndexedFile[],
  symbols: readonly WarmIndexedSymbol[],
): WarmIndexSnapshot {
  const fileCount = files.length;
  const filePaths = new Array<string>(fileCount);
  const fileNames = new Array<string>(fileCount);
  const fileNamesLower = new Array<string>(fileCount);
  const filePathsLower = new Array<string>(fileCount);
  const fileRevs = new Array<number>(fileCount);
  const filePathToId = new Map<string, number>();

  const fileExact = new Map<string, number[]>();
  const filePrefix2 = new Map<string, number[]>();
  const fileTrigrams = new Map<string, number[]>();

  let actualFileCount = 0;
  for (let i = 0; i < fileCount; i++) {
    const f = files[i];
    if (!f || !f.path) continue;
    const norm = normalizePathKey(f.path);
    const existing = filePathToId.get(norm);
    if (existing !== undefined) {
      if (typeof f.rev === 'number') fileRevs[existing] = f.rev;
      continue;
    }
    const id = actualFileCount++;
    const base = basenameOf(norm);
    const baseLower = base.toLowerCase();
    filePaths[id] = norm;
    fileNames[id] = base;
    fileNamesLower[id] = baseLower;
    filePathsLower[id] = norm.toLowerCase();
    fileRevs[id] = f.rev ?? 0;
    filePathToId.set(norm, id);

    if (baseLower.length > 0) {
      pushPosting(fileExact, baseLower, id);
      pushPosting(filePrefix2, baseLower.length >= 2 ? baseLower.slice(0, 2) : baseLower, id);
      indexTrigrams(fileTrigrams, baseLower, id);
    }
  }
  filePaths.length = actualFileCount;
  fileNames.length = actualFileCount;
  fileNamesLower.length = actualFileCount;
  filePathsLower.length = actualFileCount;
  fileRevs.length = actualFileCount;

  for (let i = 0; i < symbols.length; i++) {
    const s = symbols[i];
    if (!s || !s.path || !s.name) continue;
    const norm = normalizePathKey(s.path);
    if (!filePathToId.has(norm)) {
      const id = filePaths.length;
      const base = basenameOf(norm);
      const baseLower = base.toLowerCase();
      filePaths.push(norm);
      fileNames.push(base);
      fileNamesLower.push(baseLower);
      filePathsLower.push(norm.toLowerCase());
      fileRevs.push(0);
      filePathToId.set(norm, id);
      if (baseLower.length > 0) {
        pushPosting(fileExact, baseLower, id);
        pushPosting(filePrefix2, baseLower.length >= 2 ? baseLower.slice(0, 2) : baseLower, id);
        indexTrigrams(fileTrigrams, baseLower, id);
      }
    }
  }

  const symCount = symbols.length;
  const symNames = new Array<string>(symCount);
  const symNamesLower = new Array<string>(symCount);
  const symFileIds = new Int32Array(symCount);
  const symLines = new Int32Array(symCount);
  const symCols = new Int32Array(symCount);
  const symKinds = new Array<string>(symCount);
  const symContainers = new Array<string | null>(symCount);
  const symPreviews = new Array<string>(symCount);

  const symExact = new Map<string, number[]>();
  const symPrefix2 = new Map<string, number[]>();
  const symTrigrams = new Map<string, number[]>();

  let actualSymCount = 0;
  for (let i = 0; i < symCount; i++) {
    const s = symbols[i];
    if (!s || !s.name || !s.path) continue;
    const fileId = filePathToId.get(normalizePathKey(s.path));
    if (fileId === undefined) continue;
    const id = actualSymCount++;
    const lower = s.name.toLowerCase();
    symNames[id] = s.name;
    symNamesLower[id] = lower;
    symFileIds[id] = fileId;
    symLines[id] = Math.max(1, Math.trunc(s.line || 1));
    symCols[id] = Math.max(1, Math.trunc(s.column || 1));
    symKinds[id] = s.kind || 'symbol';
    symContainers[id] = s.container ?? null;
    symPreviews[id] = s.preview || s.name;

    pushPosting(symExact, lower, id);
    pushPosting(symPrefix2, lower.length >= 2 ? lower.slice(0, 2) : lower, id);
    indexTrigrams(symTrigrams, lower, id);
  }

  symNames.length = actualSymCount;
  symNamesLower.length = actualSymCount;
  symKinds.length = actualSymCount;
  symContainers.length = actualSymCount;
  symPreviews.length = actualSymCount;

  return {
    generation,
    rootKey,
    builtAt: Date.now(),
    filePaths,
    fileNames,
    fileNamesLower,
    filePathsLower,
    fileRevs,
    filePathToId,
    symNames,
    symNamesLower,
    symFileIds: actualSymCount === symCount ? symFileIds : symFileIds.subarray(0, actualSymCount),
    symLines: actualSymCount === symCount ? symLines : symLines.subarray(0, actualSymCount),
    symCols: actualSymCount === symCount ? symCols : symCols.subarray(0, actualSymCount),
    symKinds,
    symContainers,
    symPreviews,
    symExact,
    symPrefix2,
    symTrigrams,
    fileExact,
    filePrefix2,
    fileTrigrams,
  };
}

function extractUniqueTrigrams(qLower: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (let i = 0; i <= qLower.length - 3; i++) {
    const tri = qLower.slice(i, i + 3);
    if (!seen.has(tri)) {
      seen.add(tri);
      out.push(tri);
    }
  }
  return out;
}

/** Intersect sorted posting lists starting from the smallest posting list. */
function intersectSortedPostings(lists: readonly number[][], cap = 4096): number[] {
  if (lists.length === 0) return [];
  if (lists.length === 1) return lists[0].length <= cap ? lists[0] : lists[0].slice(0, cap);

  const sorted = [...lists].sort((a, b) => a.length - b.length);
  let current = sorted[0];
  if (current.length === 0) return [];

  for (let li = 1; li < sorted.length; li++) {
    const next = sorted[li];
    if (next.length === 0) return [];
    const merged: number[] = [];
    let i = 0;
    let j = 0;
    while (i < current.length && j < next.length) {
      const a = current[i];
      const b = next[j];
      if (a === b) {
        merged.push(a);
        i++;
        j++;
        if (merged.length >= cap && li === sorted.length - 1) break;
      } else if (a < b) {
        i++;
      } else {
        j++;
      }
    }
    current = merged;
    if (current.length === 0) return [];
  }
  return current;
}

export function scoreWarmMatch(
  candidateLower: string,
  candidateOriginal: string,
  qLower: string,
): number {
  if (candidateLower === qLower) return 1000;
  if (candidateLower.startsWith(qLower)) return 820 - Math.min(200, candidateLower.length - qLower.length);
  const idx = candidateLower.indexOf(qLower);
  if (idx < 0) return -1;
  const prev = idx > 0 ? candidateOriginal.charCodeAt(idx - 1) : 0;
  const cur = candidateOriginal.charCodeAt(idx);
  const boundary =
    prev === 95 || prev === 45 || prev === 46 || prev === 47 ||
    (prev >= 97 && prev <= 122 && cur >= 65 && cur <= 90);
  return (boundary ? 650 : 500) - Math.min(200, idx * 4) - Math.min(120, candidateLower.length);
}

export function queryWarmCandidates(
  exactMap: ReadonlyMap<string, number[]>,
  prefix2Map: ReadonlyMap<string, number[]>,
  trigramMap: ReadonlyMap<string, number[]>,
  qLower: string,
  scanCap = 4096,
): number[] {
  const exact = exactMap.get(qLower);
  if (qLower.length < 3) {
    const out: number[] = [];
    if (exact) {
      for (let i = 0; i < exact.length && out.length < scanCap; i++) out.push(exact[i]);
    }
    if (qLower.length === 2) {
      const pref = prefix2Map.get(qLower);
      if (pref) {
        for (let i = 0; i < pref.length && out.length < scanCap; i++) out.push(pref[i]);
      }
      return out;
    }
    for (const [k, ids] of prefix2Map) {
      if (k.startsWith(qLower)) {
        for (let i = 0; i < ids.length && out.length < scanCap; i++) out.push(ids[i]);
        if (out.length >= scanCap) break;
      }
    }
    return out;
  }

  const trigrams = extractUniqueTrigrams(qLower);
  const lists: number[][] = [];
  for (let i = 0; i < trigrams.length; i++) {
    const list = trigramMap.get(trigrams[i]);
    if (!list || list.length === 0) return exact ? [...exact] : [];
    lists.push(list);
  }
  const intersected = intersectSortedPostings(lists, scanCap);
  if (!exact || exact.length === 0) return intersected;
  const seen = new Set<number>(exact);
  const merged = [...exact];
  for (let i = 0; i < intersected.length && merged.length < scanCap; i++) {
    if (!seen.has(intersected[i])) merged.push(intersected[i]);
  }
  return merged;
}

export function flattenIdeSymbols(
  path: string,
  nodes: readonly IdeSymbolNode[],
  container: string | null = null,
  out: WarmIndexedSymbol[] = [],
): WarmIndexedSymbol[] {
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    if (!n || !n.name) continue;
    out.push({
      name: n.name,
      path,
      line: Math.max(1, Math.trunc(n.line || 1)),
      column: 1,
      kind: n.kind || 'symbol',
      container,
      preview: n.detail ? `${n.name} ${n.detail}` : n.name,
    });
    if (Array.isArray(n.children) && n.children.length > 0) {
      flattenIdeSymbols(path, n.children, n.name, out);
    }
  }
  return out;
}
