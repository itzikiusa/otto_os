/** Autosave failure state, per buffer path. A silent (auto) save that fails for any
 *  reason other than a conflict must not vanish: the buffer is marked "Not saved" and
 *  ONE persistent notice is shown per buffer until a save of that path succeeds — later
 *  failures of the same buffer update the reason but never stack more notices. The
 *  buffer content is never touched here. */
export interface SaveFailure { path: string; name: string; reason: string; notified: boolean }

export class IdeSaveFailures {
  private readonly byPath = new Map<string, SaveFailure>();

  /** Record a failed save. Returns true when the caller should show the notice (the first
   *  failure since the last success), false when one is already showing. */
  fail(path: string, name: string, reason: string): boolean {
    const prev = this.byPath.get(path);
    if (prev) { prev.reason = reason; prev.name = name; return false; }
    this.byPath.set(path, { path, name, reason, notified: true });
    return true;
  }

  /** A save of `path` succeeded (or the tab closed): forget the failure. Returns whether
   *  one was pending, so the caller can dismiss its notice. */
  succeed(path: string): boolean { return this.byPath.delete(path); }

  get(path: string): SaveFailure | undefined { return this.byPath.get(path); }
  has(path: string): boolean { return this.byPath.has(path); }
}

/** The one notice title: "Couldn’t save <file>". */
export function saveFailureTitle(name: string): string { return `Couldn’t save ${name}`; }
