// Compact front-coded serializer & deserializer for the IDE warm symbol index (OT-16.03).
// Keeps 100k-file + 100k-symbol snapshots well within realistic Web Storage (~5 MB)
// quotas under default settings while prioritizing hot/recently-touched files and
// gracefully stepping down on QuotaExceededError.

import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import type { WarmIndexedFile, WarmIndexedSymbol } from './ideWarmSymbolIndex.ts';

export const WARM_INDEX_CACHE_VERSION_V1 = 1;
export const WARM_INDEX_CACHE_VERSION = 2;
/** Default serialized cache budget (~3.8 MB) — fits safely inside standard 5 MB Web Storage. */
export const DEFAULT_PERSIST_MAX_BYTES = 3_800_000;
/** Minimum retry byte budget when a host enforces an even tighter quota. */
export const MIN_PERSIST_RETRY_BYTES = 128_000;

export interface WarmCacheSnapshotInput {
  rootKey: string;
  filePaths: readonly string[];
  fileRevs: Uint32Array | readonly number[];
  symNames: readonly string[];
  symFileIds: Int32Array;
  symLines: Int32Array;
  symCols: Int32Array;
  symKinds: readonly string[];
  symContainers: readonly (string | null)[];
  /** Hot / recently-visited or edited file paths kept first when storage quota is tight. */
  priorityPaths?: ReadonlySet<string>;
}

export interface WarmCacheSerializeOpts {
  maxBytes?: number;
  maxFiles?: number;
  maxSymbols?: number;
}

interface SerializedWarmCacheV1 {
  v: 1;
  rootKey: string;
  savedAt: number;
  files: Array<[string, number]>;
  symbols: Array<[string, number, number, number, string, string]>;
}

interface SerializedWarmCacheV2 {
  v: 2;
  rootKey: string;
  savedAt: number;
  kinds: string[];
  filesBlob: string;
  symsBlob: string;
  truncatedFiles?: number;
  truncatedSymbols?: number;
}

const REC_SEP = '~';
const FIELD_SEP = '|';

function encodeField(s: string): string {
  if (s.indexOf('%') < 0 && s.indexOf(FIELD_SEP) < 0 && s.indexOf(REC_SEP) < 0) return s;
  return s.replace(/%/g, '%25').replace(/\|/g, '%7C').replace(/~/g, '%7E');
}

function decodeField(s: string): string {
  if (s.indexOf('%') < 0) return s;
  return s.replace(/%7E/g, REC_SEP).replace(/%7C/g, FIELD_SEP).replace(/%25/g, '%');
}

function commonPrefixLen(a: string, b: string): number {
  const max = a.length < b.length ? a.length : b.length;
  let i = 0;
  while (i < max && a.charCodeAt(i) === b.charCodeAt(i)) i++;
  return i;
}

function encodeSortedFilesAndSymbols(
  snap: WarmCacheSnapshotInput,
  selectedFileIds: number[],
  selectedSymIds: number[],
  truncatedFiles: number,
  truncatedSymbols: number,
): string {
  // Sort selected files lexicographically so adjacent paths share maximal prefixes.
  selectedFileIds.sort((a, b) => (snap.filePaths[a] < snap.filePaths[b] ? -1 : snap.filePaths[a] > snap.filePaths[b] ? 1 : 0));

  const oldToNewFileId = new Int32Array(snap.filePaths.length).fill(-1);
  const fileChunks: string[] = new Array(selectedFileIds.length);
  let prevPath = '';
  for (let newId = 0; newId < selectedFileIds.length; newId++) {
    const oldId = selectedFileIds[newId];
    oldToNewFileId[oldId] = newId;
    const p = snap.filePaths[oldId];
    const pfx = commonPrefixLen(prevPath, p);
    const suffix = encodeField(p.slice(pfx));
    const rev = snap.fileRevs[oldId];
    fileChunks[newId] = rev === 1
      ? `${pfx.toString(36)}${FIELD_SEP}${suffix}`
      : `${pfx.toString(36)}${FIELD_SEP}${suffix}${FIELD_SEP}${rev.toString(36)}`;
    prevPath = p;
  }

  // Sort selected symbols by name for tight front-coding compression.
  selectedSymIds.sort((a, b) => (snap.symNames[a] < snap.symNames[b] ? -1 : snap.symNames[a] > snap.symNames[b] ? 1 : a - b));

  const kindToIdx = new Map<string, number>();
  const kinds: string[] = [];
  const symChunks: string[] = [];
  let prevName = '';
  for (let i = 0; i < selectedSymIds.length; i++) {
    const sid = selectedSymIds[i];
    const newFid = oldToNewFileId[snap.symFileIds[sid]];
    if (newFid < 0) continue;
    const name = snap.symNames[sid];
    const pfx = commonPrefixLen(prevName, name);
    const suffix = encodeField(name.slice(pfx));
    const kind = snap.symKinds[sid] || 'symbol';
    let kIdx = kindToIdx.get(kind);
    if (kIdx === undefined) {
      kIdx = kinds.length;
      kindToIdx.set(kind, kIdx);
      kinds.push(kind);
    }
    const line = snap.symLines[sid];
    const col = snap.symCols[sid];
    const container = snap.symContainers[sid] ?? '';
    let row = `${pfx.toString(36)}${FIELD_SEP}${suffix}${FIELD_SEP}${newFid.toString(36)}${FIELD_SEP}${line.toString(36)}${FIELD_SEP}${kIdx.toString(36)}`;
    if (container) {
      row += `${FIELD_SEP}${col.toString(36)}${FIELD_SEP}${encodeField(container)}`;
    } else if (col !== 1) {
      row += `${FIELD_SEP}${col.toString(36)}`;
    }
    symChunks.push(row);
    prevName = name;
  }

  const payload: SerializedWarmCacheV2 = {
    v: WARM_INDEX_CACHE_VERSION,
    rootKey: snap.rootKey,
    savedAt: Date.now(),
    kinds,
    filesBlob: fileChunks.join(REC_SEP),
    symsBlob: symChunks.join(REC_SEP),
    ...(truncatedFiles > 0 ? { truncatedFiles } : {}),
    ...(truncatedSymbols > 0 ? { truncatedSymbols } : {}),
  };
  return JSON.stringify(payload);
}

/**
 * Select a priority-ordered subset of files & symbols that fits inside `maxBytes`
 * (and optional `maxFiles`/`maxSymbols`). Priority/hot paths are always retained first.
 */
function selectPrioritySubset(
  snap: WarmCacheSnapshotInput,
  fileCap: number,
  symCap: number,
): { fileIds: number[]; symIds: number[] } {
  const totalFiles = snap.filePaths.length;
  const totalSyms = snap.symNames.length;
  const priority = snap.priorityPaths;

  // Build per-file symbol lists so selecting a file cleanly pulls its symbols.
  const symsByFile = new Map<number, number[]>();
  for (let i = 0; i < totalSyms; i++) {
    const fid = snap.symFileIds[i];
    if (fid < 0 || fid >= totalFiles) continue;
    const list = symsByFile.get(fid);
    if (list) list.push(i);
    else symsByFile.set(fid, [i]);
  }

  const chosenFileSet = new Uint8Array(totalFiles);
  const fileIds: number[] = [];
  const addFile = (fid: number) => {
    if (chosenFileSet[fid] || fileIds.length >= fileCap) return;
    chosenFileSet[fid] = 1;
    fileIds.push(fid);
  };

  // Tier 1: Hot / recently-touched or edited files.
  if (priority && priority.size > 0) {
    for (let i = 0; i < totalFiles && fileIds.length < fileCap; i++) {
      if (priority.has(snap.filePaths[i])) addFile(i);
    }
  }
  // Tier 2: Strided spread across symbol-bearing files so every directory stays represented.
  if (fileIds.length < fileCap) {
    const remaining = fileCap - fileIds.length;
    const stride = Math.max(1, Math.floor(totalFiles / Math.max(1, remaining)));
    for (let i = 0; i < totalFiles && fileIds.length < fileCap; i += stride) {
      if (symsByFile.has(i)) addFile(i);
    }
  }
  // Tier 3: Fill remaining file slots.
  for (let i = 0; i < totalFiles && fileIds.length < fileCap; i++) {
    addFile(i);
  }

  // Gather symbols for chosen files, keeping Tier 1 hot-file symbols first.
  const symIds: number[] = [];
  for (let i = 0; i < fileIds.length && symIds.length < symCap; i++) {
    const list = symsByFile.get(fileIds[i]);
    if (!list) continue;
    for (let j = 0; j < list.length && symIds.length < symCap; j++) {
      symIds.push(list[j]);
    }
  }
  return { fileIds, symIds };
}

/** Serialize a warm snapshot using compact front-coded v2 encoding within byte/count budgets. */
export function serializeWarmCache(
  snap: WarmCacheSnapshotInput,
  opts: WarmCacheSerializeOpts = {},
): string {
  const totalFiles = snap.filePaths.length;
  const totalSyms = snap.symNames.length;
  const maxBytes = Math.max(1024, Math.floor(opts.maxBytes ?? DEFAULT_PERSIST_MAX_BYTES));
  const explicitFileCap = opts.maxFiles !== undefined ? Math.min(totalFiles, Math.max(0, Math.floor(opts.maxFiles))) : totalFiles;
  const explicitSymCap = opts.maxSymbols !== undefined ? Math.min(totalSyms, Math.max(0, Math.floor(opts.maxSymbols))) : totalSyms;

  let fileCap = explicitFileCap;
  let symCap = explicitSymCap;

  // Fast path: try full (or explicitly capped) set first — 100k files + 100k symbols is ~3.2 MB!
  let selected: { fileIds: number[]; symIds: number[] };
  if (fileCap === totalFiles && symCap === totalSyms) {
    const allFiles = new Array<number>(totalFiles);
    for (let i = 0; i < totalFiles; i++) allFiles[i] = i;
    const allSyms = new Array<number>(totalSyms);
    for (let i = 0; i < totalSyms; i++) allSyms[i] = i;
    selected = { fileIds: allFiles, symIds: allSyms };
  } else {
    selected = selectPrioritySubset(snap, fileCap, symCap);
  }

  let encoded = encodeSortedFilesAndSymbols(
    snap,
    selected.fileIds,
    selected.symIds,
    totalFiles - selected.fileIds.length,
    totalSyms - selected.symIds.length,
  );
  if (encoded.length <= maxBytes) return encoded;

  // Over byte budget: scale file/symbol caps proportionally with priority retention until within maxBytes.
  for (let attempt = 0; attempt < 6 && encoded.length > maxBytes; attempt++) {
    const ratio = Math.min(0.85, (maxBytes * 0.9) / Math.max(1, encoded.length));
    fileCap = Math.max(1, Math.floor(selected.fileIds.length * ratio));
    symCap = Math.max(0, Math.floor(selected.symIds.length * ratio));
    selected = selectPrioritySubset(snap, fileCap, symCap);
    encoded = encodeSortedFilesAndSymbols(
      snap,
      selected.fileIds,
      selected.symIds,
      totalFiles - selected.fileIds.length,
      totalSyms - selected.symIds.length,
    );
  }
  return encoded;
}

export interface DecodedWarmCache {
  rootKey: string;
  files: WarmIndexedFile[];
  symbols: WarmIndexedSymbol[];
}

/** Safely decode a v2 (compact front-coded) or v1 (legacy array) cache payload. */
export function deserializeWarmCacheJson(
  raw: string | null | undefined,
  expectedRootKey?: string,
): DecodedWarmCache | null {
  if (!raw) return null;
  const parsed = safeJsonParseObject<
    (Partial<Omit<SerializedWarmCacheV1, 'v'>> & Partial<Omit<SerializedWarmCacheV2, 'v'>> & { v?: number }) | null
  >(raw, null);
  if (!parsed || typeof parsed.rootKey !== 'string') return null;
  if (expectedRootKey && parsed.rootKey !== expectedRootKey) return null;

  if (parsed.v === WARM_INDEX_CACHE_VERSION) {
    if (typeof parsed.filesBlob !== 'string' || typeof parsed.symsBlob !== 'string' || !Array.isArray(parsed.kinds)) {
      return null;
    }
    const kinds = parsed.kinds.map((k) => (typeof k === 'string' && k ? k : 'symbol'));
    const files: WarmIndexedFile[] = [];
    if (parsed.filesBlob.length > 0) {
      const rows = parsed.filesBlob.split(REC_SEP);
      let prevPath = '';
      for (let i = 0; i < rows.length; i++) {
        const parts = rows[i].split(FIELD_SEP);
        if (parts.length < 2) continue;
        const pfx = parseInt(parts[0], 36);
        if (!Number.isFinite(pfx) || pfx < 0 || pfx > prevPath.length) return null;
        const path = prevPath.slice(0, pfx) + decodeField(parts[1]);
        if (!path) continue;
        const rev = parts.length >= 3 ? parseInt(parts[2], 36) : 1;
        files.push({ path, rev: Number.isFinite(rev) && rev >= 0 ? rev : 1 });
        prevPath = path;
      }
    }

    const symbols: WarmIndexedSymbol[] = [];
    if (parsed.symsBlob.length > 0) {
      const rows = parsed.symsBlob.split(REC_SEP);
      let prevName = '';
      for (let i = 0; i < rows.length; i++) {
        const parts = rows[i].split(FIELD_SEP);
        if (parts.length < 5) continue;
        const pfx = parseInt(parts[0], 36);
        if (!Number.isFinite(pfx) || pfx < 0 || pfx > prevName.length) return null;
        const name = prevName.slice(0, pfx) + decodeField(parts[1]);
        const fid = parseInt(parts[2], 36);
        const line = parseInt(parts[3], 36);
        const kIdx = parseInt(parts[4], 36);
        if (!name || !Number.isFinite(fid) || fid < 0 || fid >= files.length) continue;
        const col = parts.length >= 6 && parts[5] !== '' ? parseInt(parts[5], 36) : 1;
        const container = parts.length >= 7 && parts[6] !== '' ? decodeField(parts[6]) : null;
        symbols.push({
          name,
          path: files[fid].path,
          line: Number.isFinite(line) && line > 0 ? line : 1,
          column: Number.isFinite(col) && col > 0 ? col : 1,
          kind: kinds[kIdx] ?? 'symbol',
          container,
        });
        prevName = name;
      }
    }
    return { rootKey: parsed.rootKey, files, symbols };
  }

  if (parsed.v === WARM_INDEX_CACHE_VERSION_V1) {
    if (!Array.isArray(parsed.files) || !Array.isArray(parsed.symbols)) return null;
    const files: WarmIndexedFile[] = [];
    for (let i = 0; i < parsed.files.length; i++) {
      const row = parsed.files[i];
      if (Array.isArray(row) && typeof row[0] === 'string' && row[0].length > 0) {
        files.push({ path: row[0], rev: typeof row[1] === 'number' ? row[1] : 0 });
      }
    }
    const symbols: WarmIndexedSymbol[] = [];
    for (let i = 0; i < parsed.symbols.length; i++) {
      const row = parsed.symbols[i];
      if (!Array.isArray(row) || typeof row[0] !== 'string' || typeof row[1] !== 'number') continue;
      const file = files[row[1]];
      if (!file) continue;
      symbols.push({
        name: row[0],
        path: file.path,
        line: typeof row[2] === 'number' ? row[2] : 1,
        column: typeof row[3] === 'number' ? row[3] : 1,
        kind: typeof row[4] === 'string' && row[4] ? row[4] : 'symbol',
        container: typeof row[5] === 'string' && row[5] ? row[5] : null,
      });
    }
    return { rootKey: parsed.rootKey, files, symbols };
  }

  return null;
}
