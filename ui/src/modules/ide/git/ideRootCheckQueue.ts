// Closed project folders are not looked into when a project opens (syncVisibleRoots probes the
// primary, the open file's and the expanded ones). A row without a mark would then read as "no
// changes". This queue looks into the rest in the background: the rows on screen first, two at
// a time, each folder once. Scrolling only changes who is next.

export type RootCheckState = 'checked' | 'none' | 'unknown';

export interface RootCheckHost {
  /** Everything whose changes the tree should know, in tree order. */
  items(): readonly string[];
  /** What is known without asking: 'checked' = its status is read, 'none' = no repository there. */
  state(path: string): RootCheckState;
  /** Find the repository and read its status. Rejects, or answers 'unknown', when it could not. */
  check(path: string): Promise<RootCheckState>;
  /** Folders inside a project folder that need their own look: its submodules, or, when it is no
   *  repository itself, the folders in it (a folder of repositories). */
  children(path: string, state: RootCheckState): Promise<readonly string[]>;
}

/** Folders looked into below one project folder. */
export const CHILD_LIMIT = 60;

export class RootCheckQueue {
  private readonly host: RootCheckHost;
  private readonly onchange: () => void;
  private readonly limit: number;
  private readonly settled = new Set<string>();
  private readonly failures = new Set<string>();
  private readonly busy = new Set<string>();
  /** Folders found inside a project folder, and how many more there were. */
  private readonly inside = new Map<string, { paths: readonly string[]; skipped: number }>();
  private visible: ReadonlySet<string> = new Set();
  private paused = true;
  private gen = 0;

  constructor(host: RootCheckHost, onchange: () => void, limit = 2) {
    this.host = host;
    this.onchange = onchange;
    this.limit = limit;
  }

  /** Something the queue depends on changed: the project's folders, the rows on screen. */
  sync(visible: ReadonlySet<string>): void {
    this.visible = visible;
    this.paused = false;
    this.pump();
    this.onchange();
  }

  /** The page is hidden: what runs finishes, nothing new starts. */
  pause(): void {
    this.paused = true;
  }

  /** Ask again about the folders that could not be checked. */
  retry(): void {
    this.failures.clear();
    this.pump();
    this.onchange();
  }

  /** Another project: nothing known carries over. */
  reset(): void {
    this.gen++;
    this.settled.clear();
    this.failures.clear();
    this.busy.clear();
    this.inside.clear();
    this.onchange();
  }

  get summary(): { pending: number; failed: number } {
    let pending = 0, failed = 0;
    for (const path of this.all()) {
      if (this.failures.has(path)) failed++;
      else if (!this.done(path)) pending++;
    }
    for (const { skipped } of this.inside.values()) failed += skipped;
    return { pending, failed };
  }

  private *all(): Iterable<string> {
    const seen = new Set<string>();
    for (const path of this.host.items()) {
      if (seen.has(path)) continue;
      seen.add(path);
      yield path;
    }
    for (const { paths } of this.inside.values()) {
      for (const path of paths) {
        if (seen.has(path)) continue;
        seen.add(path);
        yield path;
      }
    }
  }

  private done(path: string): boolean {
    return this.settled.has(path);
  }

  private next(): string | null {
    let first: string | null = null;
    for (const path of this.all()) {
      if (this.busy.has(path) || this.failures.has(path) || this.done(path)) continue;
      if (this.visible.has(path)) return path;
      first ??= path;
    }
    return first;
  }

  private pump(): void {
    while (!this.paused && this.busy.size < this.limit) {
      const path = this.next();
      if (path === null) return;
      this.busy.add(path);
      void this.run(path, this.gen);
    }
  }

  private async run(path: string, gen: number): Promise<void> {
    let ok = false;
    try {
      // Opened meanwhile: its status is there already.
      const known = this.host.state(path);
      const state = known === 'checked' ? known : await this.host.check(path);
      if (gen !== this.gen) return;
      ok = state !== 'unknown';
      // One level only: a folder found this way is not searched further.
      if (ok && this.host.items().includes(path)) {
        const kids = await this.host.children(path, state);
        if (gen !== this.gen) return;
        this.inside.set(path, { paths: kids.slice(0, CHILD_LIMIT), skipped: Math.max(0, kids.length - CHILD_LIMIT) });
      }
    } catch {
      ok = false;
    }
    if (gen !== this.gen) return;
    this.busy.delete(path);
    if (ok) this.settled.add(path);
    else this.failures.add(path);
    this.pump();
    this.onchange();
  }
}

/** The folders of a repository's submodules, from its `.gitmodules` text. */
export function submodulePaths(text: string): string[] {
  return [...text.matchAll(/^\s*path\s*=\s*(.+?)\s*$/gm)]
    .map((m) => m[1].replace(/^"(.*)"$/, '$1').replace(/\/+$/, ''))
    .filter((p) => p && !p.startsWith('/') && !p.split('/').includes('..'));
}
