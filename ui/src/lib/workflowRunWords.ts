// Shared by Home and Workflows so both show the engine's run state consistently.
import type { ActiveWorkflowRun, AttentionKind, RunOverview, RunState } from './api/types';
import { elapsed, type StatusWord } from './statusWords.ts';

const calm = (word: string): StatusWord => ({ word, tone: '' });

/** "1st", "2nd", "3rd", "11th". */
export function ordinal(n: number): string {
  const teen = n % 100 >= 11 && n % 100 <= 13;
  const suffix = teen ? 'th' : ['th', 'st', 'nd', 'rd'][n % 10] ?? 'th';
  return `${n}${suffix}`;
}

/** The word a person-wait shows (several can wait: the oldest decides). */
export function attentionWord(kind: AttentionKind | string | undefined): string {
  switch (kind) {
    case 'approval': return 'Approval';
    case 'question': return 'Question';
    case 'verify': return 'Verify';
    case 'usage_limit': return 'Limited';
    default: return 'Needs you';
  }
}

/** A list row or run the engine did not summarize (a row from an older daemon):
 *  its state from the stored status. */
export function fallbackState(status: string, waitingApproval = false): RunState {
  switch (status) {
    case 'pending': return 'queued';
    case 'running': return waitingApproval ? 'needs_you' : 'running';
    case 'success': return 'succeeded';
    case 'error': return 'failed';
    case 'canceled': return 'canceled';
    default: return 'unknown';
  }
}

/** Run states that wait on a person (a held run blocked or out of budget too). */
const RUN_NEEDS: ReadonlySet<string> = new Set(['needs_you', 'blocked', 'exhausted']);

/** Does a workflow run wait on a person? The one rule behind the sidebar's
 *  counts, Home and the Triage list. (An older daemon sends no overview: its
 *  approval flag.) */
export function runWaits(r: Pick<ActiveWorkflowRun, 'overview' | 'waiting_approval'>): boolean {
  return r.overview ? RUN_NEEDS.has(r.overview.state) : !!r.waiting_approval;
}

/** The fields of an overview the words read. */
export type OverviewLike = Pick<RunOverview, 'state' | 'attention' | 'queue'> & Partial<Pick<RunOverview, 'hold'>>;

/** The run's word (ux.md §2.1). `startedAt`/`now` tick "Working 12m". `raw`:
 *  the state as sent, for a state this build does not know. `span`: how to write a time. */
export function runWord(ov: OverviewLike, opts: { startedAt?: string | null; now?: number; raw?: string; span?: (ms: number) => string } = {}): StatusWord {
  const since = (iso?: string | null): string => {
    if (!opts.now || !iso) return '';
    const parsed = Date.parse(iso);
    return Number.isFinite(parsed) && opts.now >= parsed ? (opts.span ?? elapsed)(opts.now - parsed) : '';
  };
  switch (ov.state) {
    case 'needs_you': {
      const base = attentionWord(ov.attention[0]?.kind);
      const dur = since(ov.attention[0]?.since);
      return { word: dur ? `${base} · ${dur}` : base, tone: 'warning' };
    }
    case 'failed': return { word: 'Failed', tone: 'danger' };
    case 'queued': {
      const base = ov.queue?.position ? `Queued · ${ordinal(ov.queue.position)}` : 'Queued';
      const dur = since(opts.startedAt);
      return calm(dur ? `${base} · ${dur}` : base);
    }
    case 'waiting': {
      const dur = since(opts.startedAt);
      return calm(dur ? `Waiting ${dur}` : 'Waiting');
    }
    case 'running': {
      const dur = since(opts.startedAt);
      return calm(dur ? `Working ${dur}` : 'Working');
    }
    case 'canceled': return calm('Canceled');
    case 'succeeded': return { word: 'Done', tone: 'success' };
    case 'paused': return calm('Paused');
    case 'blocked': {
      const dur = since(ov.hold?.since);
      return { word: dur ? `Blocked · ${dur}` : 'Blocked', tone: 'warning' };
    }
    case 'exhausted': {
      const dur = since(ov.hold?.since);
      return { word: dur ? `Out of budget · ${dur}` : 'Out of budget', tone: 'warning' };
    }
    default: {
      const raw = (opts.raw ?? ov.state ?? '').replace(/_/g, ' ');
      return calm(raw ? raw.charAt(0).toUpperCase() + raw.slice(1) : 'Unknown');
    }
  }
}
