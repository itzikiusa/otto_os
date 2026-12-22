// The open Morning briefing and Work timeline re-read behind the person. What
// was read is always shown at once; only a failure waits: the first one in a
// row says nothing, the second marks the part that failed.

/** Longest wait between two reads of a remote host that keeps failing. */
const MAX_GAP_MS = 1_800_000;

export class QuietReads {
  private misses = new Map<string, number>();

  /** Note how reading `part` went (never for a part that was skipped: its
   *  count stands). True = a first failure, not to be shown yet. `known`: the
   *  person asked for this read, or already sees that the part fails. */
  hides(part: string, failed: boolean, known: boolean): boolean {
    const n = failed ? this.count(part) + 1 : 0;
    this.misses.set(part, n);
    return failed && !known && n < 2;
  }

  /** Failed reads of `part` in a row. */
  count(part: string): number {
    return this.misses.get(part) ?? 0;
  }

  /** How long to leave a remote host alone: `base`, longer once it is known
   *  to fail (the second try is on time, so a real outage shows soon). */
  gap(part: string, base: number): number {
    return Math.min(base * 2 ** Math.max(0, this.count(part) - 1), Math.max(base, MAX_GAP_MS));
  }

  reset(): void {
    this.misses.clear();
  }
}

interface Reading {
  status: string;
  detail?: string;
  updatedAt?: string;
}

const failing = (status: string): boolean => status === 'error' || status === 'stale';

/** One briefing source as it is shown: `next`'s data, under the status it had
 *  when this is a first background failure. */
export function settleSource<T extends Reading>(reads: QuietReads, part: string, was: T, next: T, quiet: boolean): T {
  if (!reads.hides(part, failing(next.status), !quiet || failing(was.status))) return next;
  return { ...next, status: was.status, detail: was.detail, updatedAt: was.updatedAt };
}

interface Part {
  id: string;
  /** This part could not be read (not merely "showing 6 of 9"). */
  failed?: boolean;
}

/** The same for a list of parts; `skipped` ones were not read this time. */
export function settleParts<T extends Part>(reads: QuietReads, was: readonly T[], next: readonly T[], quiet: boolean, skipped: readonly string[] = []): T[] {
  return next.map((part) => {
    if (skipped.includes(part.id)) return part;
    const before = was.find((p) => p.id === part.id);
    return reads.hides(part.id, !!part.failed, !quiet || !!before?.failed) && before ? before : part;
  });
}
