// Pure LSP WorkspaceEdit parser & types (zero CodeMirror/DOM dependencies).
// Parses `documentChanges` (`TextDocumentEdit`, `CreateFile`, `RenameFile`, `DeleteFile`)
// and `changes` in exact order, preserving document revisions and surfacing any
// unsupported or malformed operation so callers can reject incomplete edits before
// touching any file.

import { fileUriToPath, pathToFileUri } from '../fileUri.ts';

/** Per-LSP-client synced document versions (updated on `didOpen`/`didChange`, cleared on `didClose`/dispose). */
const trackedClientVersions = new Map<object, Map<string, number>>();

export function trackLspDocumentVersion(clientKey: object, uri: string, version: number): void {
  let map = trackedClientVersions.get(clientKey);
  if (!map) { map = new Map(); trackedClientVersions.set(clientKey, map); }
  map.set(uri, version);
}

export function clearLspDocumentVersion(clientKey: object, uri: string): void {
  trackedClientVersions.get(clientKey)?.delete(uri);
}

export function clearLspClientVersions(clientKey: object): void {
  trackedClientVersions.delete(clientKey);
}

export function getTrackedLspDocumentVersion(documentUri: string): number | null {
  for (const map of trackedClientVersions.values()) {
    const ver = map.get(documentUri);
    if (typeof ver === 'number') return ver;
  }
  return null;
}

export interface LspPos {
  line: number;
  character: number;
}

export interface LspRange {
  start: LspPos;
  end: LspPos;
}

/** A file edit from an LSP `WorkspaceEdit`, 1-based (line, UTF-16 column), like the daemon's `IdeTextEdit`. */
export interface LspFileTextEdit {
  path: string;
  start_line: number;
  start_col: number;
  end_line: number;
  end_col: number;
  new_text: string;
}

export interface LspCreateFileOp {
  kind: 'create';
  path: string;
  uri?: string;
  overwrite?: boolean;
  ignoreIfExists?: boolean;
}

export interface LspRenameFileOp {
  kind: 'rename';
  oldPath: string;
  newPath: string;
  oldUri?: string;
  newUri?: string;
  overwrite?: boolean;
  ignoreIfExists?: boolean;
}

export interface LspTextDocumentEditOp {
  kind: 'edit';
  path: string;
  uri?: string;
  /** Document version expected by the LSP (`null` when unversioned). */
  version: number | null;
  edits: LspFileTextEdit[];
}

export type LspWorkspaceEditOp = LspCreateFileOp | LspRenameFileOp | LspTextDocumentEditOp;

export interface LspUnsupportedEditOp {
  kind: string;
  detail: string;
  path?: string;
}

export interface ParsedLspWorkspaceEdit {
  /** Ordered operations in exact execution order (`create` / `edit` / `rename`). */
  operations: LspWorkspaceEditOp[];
  /** Unsupported or malformed operations that block the entire apply. */
  unsupported: LspUnsupportedEditOp[];
  /** Human-readable rejection reason when `unsupported.length > 0`. */
  error?: string;
}

export class LspWorkspaceEditError extends Error {
  readonly code: 'unsupported' | 'stale_revision' | 'incomplete';
  readonly plan?: ParsedLspWorkspaceEdit;
  constructor(message: string, code: 'unsupported' | 'stale_revision' | 'incomplete' = 'incomplete', plan?: ParsedLspWorkspaceEdit) {
    super(message);
    this.name = 'LspWorkspaceEditError';
    this.code = code;
    this.plan = plan;
  }
}

type RawTextEdit = { range?: LspRange; newText?: string; snippet?: unknown };
type RawDocChange = {
  kind?: unknown;
  uri?: unknown;
  oldUri?: unknown;
  newUri?: unknown;
  options?: unknown;
  textDocument?: { uri?: unknown; version?: unknown };
  edits?: unknown;
};

function parseResourceOptions(
  kind: 'create' | 'rename',
  rawOptions: unknown,
  path: string | undefined,
  unsupported: LspUnsupportedEditOp[],
): { overwrite: boolean; ignoreIfExists: boolean } | null {
  if (rawOptions === undefined) return { overwrite: false, ignoreIfExists: false };
  const label = kind === 'create' ? 'Create' : 'Rename';
  if (!rawOptions || typeof rawOptions !== 'object' || Array.isArray(rawOptions)) {
    unsupported.push({ kind, path, detail: `${label} file operation has invalid options` });
    return null;
  }
  const opts = rawOptions as { overwrite?: unknown; ignoreIfExists?: unknown };
  let valid = true;
  if (opts.overwrite !== undefined && typeof opts.overwrite !== 'boolean') {
    unsupported.push({ kind, path, detail: `${label} file operation has non-boolean overwrite option` });
    valid = false;
  }
  if (opts.ignoreIfExists !== undefined && typeof opts.ignoreIfExists !== 'boolean') {
    unsupported.push({ kind, path, detail: `${label} file operation has non-boolean ignoreIfExists option` });
    valid = false;
  }
  if (!valid) return null;
  return {
    overwrite: opts.overwrite === true,
    ignoreIfExists: opts.ignoreIfExists === true,
  };
}

function isValidLspPos(p: unknown): p is LspPos {
  if (!p || typeof p !== 'object') return false;
  const pos = p as { line?: unknown; character?: unknown };
  return typeof pos.line === 'number' && Number.isFinite(pos.line) && pos.line >= 0
    && typeof pos.character === 'number' && Number.isFinite(pos.character) && pos.character >= 0;
}

function parseRawTextEdits(uri: string, rawEdits: unknown[], unsupported: LspUnsupportedEditOp[]): LspFileTextEdit[] {
  const path = fileUriToPath(uri);
  const out: LspFileTextEdit[] = [];
  for (let i = 0; i < rawEdits.length; i++) {
    const raw = rawEdits[i];
    if (!raw || typeof raw !== 'object') {
      unsupported.push({ kind: 'edit', path, detail: `Incomplete text edit for ${path}` });
      continue;
    }
    const e = raw as RawTextEdit;
    if ('snippet' in e && e.snippet !== undefined) {
      unsupported.push({ kind: 'snippet', path, detail: `Snippet text edits are not supported (${path})` });
      continue;
    }
    if (!e.range || !isValidLspPos(e.range.start) || !isValidLspPos(e.range.end) || typeof e.newText !== 'string') {
      unsupported.push({ kind: 'edit', path, detail: `Incomplete or invalid text edit for ${path}` });
      continue;
    }
    out.push({
      path,
      start_line: e.range.start.line + 1,
      start_col: e.range.start.character + 1,
      end_line: e.range.end.line + 1,
      end_col: e.range.end.character + 1,
      new_text: e.newText,
    });
  }
  return out;
}

/**
 * Parse an LSP `WorkspaceEdit` (`documentChanges` or `changes`) in exact order,
 * preserving `create`, `edit` (with `textDocument.version`), and `rename` steps
 * and recording any unsupported or malformed operation (such as `delete` or
 * snippet edits) so callers can reject incomplete edits before touching any file.
 */
export function parseLspWorkspaceEdit(raw: unknown): ParsedLspWorkspaceEdit {
  if (!raw || typeof raw !== 'object') return { operations: [], unsupported: [] };
  const ws = raw as { changes?: unknown; documentChanges?: unknown };
  const operations: LspWorkspaceEditOp[] = [];
  const unsupported: LspUnsupportedEditOp[] = [];

  if (ws.documentChanges !== undefined) {
    if (!Array.isArray(ws.documentChanges)) {
      unsupported.push({ kind: 'documentChanges', detail: 'Invalid documentChanges payload' });
    } else {
      for (let i = 0; i < ws.documentChanges.length; i++) {
        const entry = ws.documentChanges[i] as RawDocChange | null;
        if (!entry || typeof entry !== 'object') {
          unsupported.push({ kind: 'unknown', detail: 'Malformed documentChanges entry' });
          continue;
        }
        if (entry.kind !== undefined) {
          if (entry.kind === 'create') {
            if (typeof entry.uri !== 'string' || !entry.uri.trim()) {
              unsupported.push({ kind: 'create', detail: 'Create file operation is missing a URI' });
              continue;
            }
            const path = fileUriToPath(entry.uri);
            const parsedOpts = parseResourceOptions('create', entry.options, path, unsupported);
            if (!parsedOpts) continue;
            operations.push({
              kind: 'create',
              path,
              uri: entry.uri,
              overwrite: parsedOpts.overwrite,
              ignoreIfExists: parsedOpts.ignoreIfExists,
            });
          } else if (entry.kind === 'rename') {
            if (typeof entry.oldUri !== 'string' || !entry.oldUri.trim() || typeof entry.newUri !== 'string' || !entry.newUri.trim()) {
              unsupported.push({ kind: 'rename', detail: 'Rename file operation is missing source or destination URI' });
              continue;
            }
            const newPath = fileUriToPath(entry.newUri);
            const parsedOpts = parseResourceOptions('rename', entry.options, newPath, unsupported);
            if (!parsedOpts) continue;
            operations.push({
              kind: 'rename',
              oldPath: fileUriToPath(entry.oldUri),
              newPath,
              oldUri: entry.oldUri,
              newUri: entry.newUri,
              overwrite: parsedOpts.overwrite,
              ignoreIfExists: parsedOpts.ignoreIfExists,
            });
          } else if (entry.kind === 'delete') {
            const path = typeof entry.uri === 'string' && entry.uri.trim() ? fileUriToPath(entry.uri) : undefined;
            unsupported.push({
              kind: 'delete',
              path,
              detail: `Unsupported workspace edit operation: delete${path ? ` (${path})` : ''}`,
            });
          } else {
            unsupported.push({
              kind: String(entry.kind),
              detail: `Unsupported workspace edit operation: ${String(entry.kind)}`,
            });
          }
          continue;
        }
        if (entry.textDocument && typeof entry.textDocument === 'object' && typeof entry.textDocument.uri === 'string' && entry.textDocument.uri.trim() && Array.isArray(entry.edits)) {
          const uri = entry.textDocument.uri;
          const path = fileUriToPath(uri);
          const rawVer = entry.textDocument.version;
          let version: number | null = null;
          if (rawVer !== undefined && rawVer !== null) {
            if (typeof rawVer !== 'number' || !Number.isInteger(rawVer) || rawVer < 0) {
              unsupported.push({ kind: 'edit', path, detail: `Invalid document revision for ${path}` });
              continue;
            }
            version = rawVer;
          }
          const edits = parseRawTextEdits(uri, entry.edits, unsupported);
          if (edits.length > 0) operations.push({ kind: 'edit', path, uri, version, edits });
          continue;
        }
        unsupported.push({ kind: 'unknown', detail: 'Unrecognized documentChanges entry' });
      }
    }
  } else if (ws.changes !== undefined) {
    if (!ws.changes || typeof ws.changes !== 'object' || Array.isArray(ws.changes)) {
      unsupported.push({ kind: 'changes', detail: 'Invalid changes payload' });
    } else {
      for (const [uri, rawEdits] of Object.entries(ws.changes as Record<string, unknown>)) {
        if (!Array.isArray(rawEdits)) {
          const path = fileUriToPath(uri);
          unsupported.push({ kind: 'edit', path, detail: `Invalid edit list for ${path}` });
          continue;
        }
        const edits = parseRawTextEdits(uri, rawEdits, unsupported);
        if (edits.length > 0) operations.push({ kind: 'edit', path: fileUriToPath(uri), uri, version: null, edits });
      }
    }
  }

  const error = unsupported.length === 0
    ? undefined
    : unsupported.length === 1
      ? unsupported[0].detail
      : `${unsupported[0].detail} (+${unsupported.length - 1} more unsupported)`;
  return { operations, unsupported, error };
}

/** Wrap flat text edits into an ordered `ParsedLspWorkspaceEdit`, grouping edits per file in first-seen order. */
export function workspaceEditFromTextEdits(edits: readonly LspFileTextEdit[]): ParsedLspWorkspaceEdit {
  const byPath = new Map<string, LspFileTextEdit[]>();
  for (let i = 0; i < edits.length; i++) {
    const e = edits[i];
    let bucket = byPath.get(e.path);
    if (!bucket) { bucket = []; byPath.set(e.path, bucket); }
    bucket.push(e);
  }
  const operations: LspTextDocumentEditOp[] = [];
  for (const [path, list] of byPath) {
    operations.push({ kind: 'edit', path, version: null, edits: list });
  }
  return { operations, unsupported: [] };
}

/** Flatten all text edits carried by a parsed workspace edit (omitting file resource ops). */
export function flattenWorkspaceEditTextEdits(parsed: ParsedLspWorkspaceEdit): LspFileTextEdit[] {
  const out: LspFileTextEdit[] = [];
  for (let i = 0; i < parsed.operations.length; i++) {
    const op = parsed.operations[i];
    if (op.kind === 'edit') out.push(...op.edits);
  }
  return out;
}

/**
 * Validate a `textDocument/rename` `WorkspaceEdit` before converting it to flat text edits.
 * Rejects unsupported ops (like `delete`), file resource ops (`create` / `rename`) that
 * text-only rename callers cannot execute, and stale document revisions.
 */
export function validateTextOnlyRenameEdit(
  raw: unknown,
  pluginUri: string,
  pluginVersion?: number,
  lookupVersion?: (uri: string) => number | null,
): LspFileTextEdit[] {
  const plan = parseLspWorkspaceEdit(raw);
  if (plan.error) {
    throw new LspWorkspaceEditError(plan.error, 'unsupported', plan);
  }
  for (let i = 0; i < plan.operations.length; i++) {
    const op = plan.operations[i];
    if (op.kind !== 'edit') {
      throw new LspWorkspaceEditError(
        `Cannot apply rename as text-only edits: language server also requested a file ${op.kind} operation.`,
        'incomplete',
        plan,
      );
    }
    if (typeof op.version === 'number') {
      const uri = op.uri ?? pathToFileUri(op.path);
      const current = uri === pluginUri && typeof pluginVersion === 'number'
        ? pluginVersion
        : (lookupVersion ? lookupVersion(uri) : null);
      if (current !== null && current !== op.version) {
        throw new LspWorkspaceEditError(
          `The file changed while preparing the rename (expected revision ${op.version}, current ${current}). Preview the rename again.`,
          'stale_revision',
          plan,
        );
      }
    }
  }
  return flattenWorkspaceEditTextEdits(plan);
}

/**
 * Flatten a `WorkspaceEdit` (`changes` or `documentChanges`) into per-file text edits.
 * Prefer `parseLspWorkspaceEdit` whenever incomplete or resource-bearing edits must be rejected.
 */
export function workspaceEditToTextEdits(raw: unknown): LspFileTextEdit[] {
  if (!raw || typeof raw !== 'object') return [];
  const ws = raw as { changes?: Record<string, RawTextEdit[]>; documentChanges?: Array<{ textDocument?: { uri?: string }; edits?: RawTextEdit[] }> };
  const groups: Array<[string, RawTextEdit[]]> = ws.documentChanges
    ? ws.documentChanges.filter((d) => d?.textDocument?.uri && Array.isArray(d.edits)).map((d) => [d.textDocument!.uri!, d.edits!])
    : Object.entries(ws.changes ?? {});
  const out: LspFileTextEdit[] = [];
  for (const [uri, edits] of groups) {
    const path = fileUriToPath(uri);
    for (const e of edits) {
      if (!e?.range || typeof e.newText !== 'string') continue;
      out.push({
        path,
        start_line: e.range.start.line + 1,
        start_col: e.range.start.character + 1,
        end_line: e.range.end.line + 1,
        end_col: e.range.end.character + 1,
        new_text: e.newText,
      });
    }
  }
  return out;
}
