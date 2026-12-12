import { ui } from './ui.svelte';

export interface OpenFileRequest {
  /** Absolute path (already resolved against the session cwd by the caller). */
  path: string;
  /** 1-based line to reveal, if known. */
  line?: number;
  /** 1-based column to place the cursor at, if known. */
  col?: number;
  /** A FOLDER to list (the Files tree opens at it; no viewer). */
  dir?: boolean;
  /** Monotonic counter — bumped on every request so listeners fire exactly once. */
  n: number;
}

// The page with its own file viewer (Threads) gets first and exclusive
// delivery. Only the shell needs a pending request while its tab lazy-loads.
type Viewer = (req: OpenFileRequest) => void;
class OpenFileStore {
  request: OpenFileRequest | null = $state.raw(null);
  private viewer: Viewer | null = null;
  private serial = 0;
  private delivered = 0;

  /** Remounting Files or changing scope must never reopen a stale link. */
  take(): OpenFileRequest | null {
    const req = this.request;
    if (!req || req.n <= this.delivered) return null;
    this.delivered = req.n;
    return req;
  }

  claim(viewer: Viewer): () => void {
    this.delivered = this.serial;
    this.viewer = viewer;
    return () => { if (this.viewer === viewer) this.viewer = null; };
  }

  private reveal(target: Omit<OpenFileRequest, 'n'>): void {
    const req = { ...target, n: ++this.serial };
    if (this.viewer) return this.viewer(req);
    this.request = req;
    ui.openRight('files');
  }

  open(path: string, line?: number, col?: number): void {
    this.reveal({ path, line, col });
  }

  openDir(path: string): void {
    this.reveal({ path, dir: true });
  }
}

export const openFile = new OpenFileStore();
