/** Keyboard positions refer to the full filtered listing, never its DOM slice. */
export interface GridPosition { index: number; action: number; }
export function moveGrid(current: GridPosition, key: string, count: number, pageRows: number, rtl = false): GridPosition | null {
  let { index, action } = current;
  switch (key) {
    case 'ArrowUp': index--; break;
    case 'ArrowDown': index++; break;
    case 'PageUp': index -= pageRows; break;
    case 'PageDown': index += pageRows; break;
    case 'Home': index = 0; break;
    case 'End': index = count - 1; break;
    case 'ArrowLeft': action = rtl ? 1 : 0; break;
    case 'ArrowRight': action = rtl ? 0 : 1; break;
    default: return null;
  }
  return { index: Math.max(0, Math.min(Math.max(0, count - 1), index)), action };
}
export function gridAction(entry: { is_dir: boolean; is_git_repo: boolean }, action: number, gitOnly: boolean): 'open' | 'pick' | null {
  if (action === 0) return entry.is_dir ? 'open' : 'pick';
  return entry.is_dir && (!gitOnly || entry.is_git_repo) ? 'pick' : null;
}

export interface BrowseErrorMessage {
  summary: string;
  detail: string | null;
}

/** Map raw daemon/network folder-browse failures to a clear reason and next
 *  step, keeping raw exception text available on demand. */
export function formatBrowseError(err: unknown, timedOut: boolean): BrowseErrorMessage {
  if (timedOut) {
    return { summary: 'Folder listing timed out. Retry or choose another folder.', detail: null };
  }
  const msg =
    err && typeof err === 'object' && typeof (err as { message?: unknown }).message === 'string'
      ? (err as { message: string }).message
      : String(err ?? '');
  const raw = msg.trim();
  const lower = raw.toLowerCase();
  if (/permission denied|eacces|eperm|access is denied|\b403\b/.test(lower)) {
    return {
      summary: 'Permission denied for this folder. Choose another folder or check host permissions.',
      detail: raw || null,
    };
  }
  if (/no such file|not found|enoent|does not exist|\b404\b/.test(lower)) {
    return {
      summary: 'This folder wasn’t found on the host. Choose a parent folder or retry.',
      detail: raw || null,
    };
  }
  if (/not a directory|enotdir/.test(lower)) {
    return {
      summary: 'That path is a file, not a folder. Choose its parent folder instead.',
      detail: raw || null,
    };
  }
  if (/failed\s+to\s+fetch|networkerror|econnrefused|offline|load failed/.test(lower)) {
    return {
      summary: 'Couldn’t reach the Otto daemon. Check that it’s running and retry.',
      detail: raw || null,
    };
  }
  return {
    summary: 'Couldn’t open this folder. Retry or choose another folder.',
    detail: raw && raw !== 'Couldn’t open this folder.' ? raw : null,
  };
}
