import type { ConsoleLineInput } from '../debug/IdeConsoleView.svelte';
import type { IdeRunState } from '../store/ideTypes';
import { runOutputSeqBase } from '../store/ideDebugSnapshotSync';

export function createRunConsoleLines() {
  // Line `i` is sequence `base + i` (the daemon counts every line ever written),
  // so Clear and row keys survive the 2,000-line window sliding.
  // Incrementally extend/slide the cached ConsoleLineInput array so streaming chunks
  // do not re-allocate 2,000 wrapper objects on every stdout tick.
  let runConsoleCache = { runId: '', base: 0, lines: [] as ConsoleLineInput[] };
  return (run: IdeRunState | null): readonly ConsoleLineInput[] => {
    if (!run || run.output.length === 0) {
      runConsoleCache = { runId: run?.id ?? '', base: 0, lines: [] };
      return [];
    }
    const base = runOutputSeqBase(run);
    const out = run.output;
    if (runConsoleCache.runId === run.id && runConsoleCache.lines.length > 0) {
      const prevBase = runConsoleCache.base;
      const prevLines = runConsoleCache.lines;
      if (base === prevBase && out.length >= prevLines.length && out[0] === prevLines[0]?.text) {
        if (out.length === prevLines.length && out[out.length - 1] === prevLines[prevLines.length - 1]?.text) {
          return prevLines;
        }
        const next = prevLines.slice();
        for (let i = prevLines.length; i < out.length; i++) {
          next.push({ text: out[i], seq: base + i });
        }
        runConsoleCache = { runId: run.id, base, lines: next };
        return next;
      }
      const shift = base - prevBase;
      if (shift > 0 && shift < prevLines.length && out[0] === prevLines[shift]?.text) {
        const kept = prevLines.length - shift;
        const next = prevLines.slice(shift);
        for (let i = kept; i < out.length; i++) {
          next.push({ text: out[i], seq: base + i });
        }
        runConsoleCache = { runId: run.id, base, lines: next };
        return next;
      }
    }
    const fresh = new Array<ConsoleLineInput>(out.length);
    for (let i = 0; i < out.length; i++) fresh[i] = { text: out[i], seq: base + i };
    runConsoleCache = { runId: run.id, base, lines: fresh };
    return fresh;
  };
}
