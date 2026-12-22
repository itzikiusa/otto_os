// The raw design-signal log (Team design rules → Signals): newest first, read
// in pages. A background re-read brings the new rows in without a loading
// state and keeps the older pages the person loaded.
import { api } from '../../lib/api/client';
import { qs } from '../../lib/api/design';
import { keepIfSame } from '../../lib/quietRead';
import { loadErrorText } from '../../lib/loadError';
import type { DesignSignal } from '../../lib/api/types';
import type { SignalKindFilter } from './learnedHelpers';

const PAGE = 100;

export class SignalLog {
  kind: SignalKindFilter = $state('');
  rows: DesignSignal[] = $state.raw([]);
  hasMore: boolean = $state(false);
  loading: boolean = $state(false);
  error: string | null = $state(null);
  private readonly workspace: () => string | null;
  private seq = 0;
  private reads = 0;
  private busy: Promise<void> | null = null;

  constructor(workspace: () => string | null) {
    this.workspace = workspace;
  }

  /** Another workspace: nothing of the previous one may stay or land. */
  reset(): void {
    this.seq++;
    this.rows = [];
    this.hasMore = this.loading = false;
    this.error = null;
  }

  private page(offset: number): Promise<DesignSignal[]> {
    return api.get<DesignSignal[]>(`/design/signals${qs({ workspace_id: this.workspace(), kind: this.kind || undefined, limit: PAGE, offset })}`);
  }

  /** The first page, or (`append`) the next older one. */
  load(append = false): Promise<void> {
    const run = this.read(append);
    this.busy = run;
    return run.finally(() => { if (this.busy === run) this.busy = null; });
  }

  private async read(append: boolean): Promise<void> {
    if (!this.workspace()) return;
    const my = ++this.seq;
    this.loading = true;
    try {
      const page = await this.page(append ? this.rows.length : 0);
      if (my !== this.seq) return;
      const seen = new Set(this.rows.map((r) => r.id));
      this.rows = append ? [...this.rows, ...page.filter((r) => !seen.has(r.id))] : page;
      this.hasMore = page.length >= PAGE;
      this.error = null;
    } catch (e) {
      if (my === this.seq) this.error = loadErrorText(e);
    } finally {
      if (my === this.seq) this.loading = false;
    }
  }

  /** Signals were recorded elsewhere. A failed read changes nothing. */
  async reread(): Promise<void> {
    while (this.busy) await this.busy; // a load the person started goes first
    if (!this.workspace()) return;
    const my = this.seq, read = ++this.reads;
    const page = await this.page(0).catch(() => null);
    if (!page || my !== this.seq || read !== this.reads) return;
    const last = page.length >= PAGE ? this.rows.findIndex((r) => r.id === page[page.length - 1].id) : -1;
    if (last < 0) this.hasMore = page.length >= PAGE;
    this.rows = keepIfSame(this.rows, last < 0 ? page : [...page, ...this.rows.slice(last + 1)]);
    this.error = null;
  }
}
