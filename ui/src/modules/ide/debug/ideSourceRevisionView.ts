// Read-only virtual revision tab builder for stale debug source inspection (OT-17.02).
// Pure TypeScript so both `idePauseHistory.svelte.ts` / `ideStore.svelte.ts` and `node --test` share it.

import type { IdeOpenTab } from '../store/ideTypes.ts';

export const REVISION_TAB_SCHEME = 'revision://';

export function isVirtualRevisionPath(path: string | null | undefined): boolean {
  return typeof path === 'string' && path.startsWith(REVISION_TAB_SCHEME);
}

export function formatRevisionTabPath(filePath: string, revision: string): string {
  const shortRev = revision.trim().slice(0, 12) || 'rev';
  const cleanFile = filePath.replace(/\\/g, '/').replace(/^\/+/, '');
  return `${REVISION_TAB_SCHEME}${shortRev}/${cleanFile}`;
}

export function inferRevisionLanguage(filePath: string): string {
  const clean = filePath.split('?')[0] ?? filePath;
  const base = clean.split('/').pop() ?? clean;
  const ext = base.includes('.') ? base.slice(base.lastIndexOf('.') + 1).toLowerCase() : '';
  switch (ext) {
    case 'ts':
    case 'mts':
    case 'cts':
      return 'typescript';
    case 'tsx':
      return 'tsx';
    case 'js':
    case 'mjs':
    case 'cjs':
      return 'javascript';
    case 'jsx':
      return 'jsx';
    case 'go':
      return 'go';
    case 'rs':
      return 'rust';
    case 'py':
    case 'pyi':
      return 'python';
    case 'java':
      return 'java';
    case 'kt':
    case 'kts':
      return 'kotlin';
    case 'cs':
      return 'csharp';
    case 'c':
    case 'h':
      return 'c';
    case 'cc':
    case 'cpp':
    case 'cxx':
    case 'hpp':
      return 'cpp';
    case 'zig':
      return 'zig';
    case 'svelte':
      return 'svelte';
    case 'json':
      return 'json';
    case 'yaml':
    case 'yml':
      return 'yaml';
    case 'toml':
      return 'toml';
    case 'md':
      return 'markdown';
    default:
      return 'plaintext';
  }
}

export interface OpenReadOnlyRevisionHost {
  tabs: IdeOpenTab[];
  activePath: string | null;
  jumpTo?(path: string, line: number, col?: number): void;
}

/**
 * Open a historical source revision in a dedicated read-only virtual tab so the
 * developer inspects the exact revision content returned by `/source-revision`
 * without altering or confusing it with the edited workspace file (OT-17.02).
 */
export function openReadOnlyRevisionTab(
  host: OpenReadOnlyRevisionHost,
  opts: {
    filePath: string;
    revision: string;
    content: string;
    line?: number;
    language?: string;
    lastAccessedAt?: number;
  },
): IdeOpenTab {
  const virtualPath = formatRevisionTabPath(opts.filePath, opts.revision);
  const base = opts.filePath.replace(/\\/g, '/').split('/').pop() || opts.filePath;
  const shortRev = opts.revision.trim().slice(0, 8) || 'rev';
  const name = `${base} @ ${shortRev} (read-only)`;
  const normalizedContent = opts.content.replace(/\r\n?/g, '\n');
  const language = opts.language || inferRevisionLanguage(opts.filePath);
  const stamp = opts.lastAccessedAt ?? Date.now();

  const existing = host.tabs.find((t) => t.path === virtualPath);
  let tab: IdeOpenTab;
  if (existing) {
    existing.name = name;
    existing.content = normalizedContent;
    existing.savedContent = normalizedContent;
    existing.language = language;
    existing.dirty = false;
    existing.readOnly = true;
    existing.truncated = false;
    existing.binary = false;
    existing.loading = false;
    existing.error = null;
    existing.preview = false;
    existing.lastAccessedAt = stamp;
    tab = existing;
  } else {
    tab = {
      path: virtualPath,
      name,
      content: normalizedContent,
      savedContent: normalizedContent,
      eol: '\n',
      savedEol: '\n',
      language,
      dirty: false,
      readOnly: true,
      truncated: false,
      binary: false,
      loading: false,
      error: null,
      preview: false,
      pinned: false,
      lastAccessedAt: stamp,
    };
    host.tabs = [...host.tabs, tab];
  }
  host.activePath = virtualPath;
  if (opts.line && opts.line > 0) {
    host.jumpTo?.(virtualPath, opts.line, 1);
  }
  return tab;
}
