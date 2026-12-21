// A pending decision has one server-assigned ID, even when the list, the
// event stream and a notice all mention it. Never infer identity from text
// or a session ID alone (one session can have several requests).
import type { McpApproval } from '../api/types';
import { safeJsonParse } from '../safeJson';
import { auth } from './auth.svelte';
import { nowMinute } from './now.svelte';
import { lsGet, lsSet } from '../storage';

type Decision = 'approve' | 'deny';
const key = (user: string) => 'otto.snoozed.v1.' + user;

class ApprovalFeed {
  owner = $state('');
  private snapshot = $state.raw<McpApproval[]>([]);
  private settled = new Set<string>();
  busy = $state<Record<string, Decision>>({});
  private revision = $state(0);
  private later = $derived.by(() => {
    void this.revision;
    const data = safeJsonParse<unknown>(lsGet(key(this.user)), null);
    if (data && typeof data === 'object' && !Array.isArray(data)) return data as Record<string, number>;
    return {};
  });
  get user() { return auth.me?.id ?? ''; }
  private pending = $derived.by(() => {
    if (!this.user || this.owner !== this.user || !auth.can('mcp', 'view')) return [];
    return this.snapshot.filter(a => !a.expires_at || Date.parse(a.expires_at) > nowMinute());
  });
  active = $derived(this.pending.filter(a => !this.until('approval:' + a.id)));
  snoozed = $derived(this.pending.filter(a => !!this.until('approval:' + a.id)));

  inWorkspace(id: string | null) {
    return this.active.filter(a => !a.workspace_id || a.workspace_id === id);
  }
  knows(id: string) {
    return this.owner === this.user && (this.snapshot.some(a => a.id === id) || this.settled.has(id));
  }

  own(user: string) {
    if (user === this.owner) return;
    this.owner = user;
    this.snapshot = [];
    this.busy = {};
    this.settled.clear();
  }
  publish(rows: McpApproval[]) {
    const pending = new Map<string, McpApproval>();
    for (const a of rows) {
      if (a.status === 'pending' && !this.settled.has(a.id)) pending.set(a.id, a);
    }
    this.snapshot = [...pending.values()];
    return this.snapshot;
  }
  settle(id: string) {
    this.settled.add(id);
    if (this.settled.size > 500) this.settled.delete(this.settled.values().next().value!);
    this.snapshot = this.snapshot.filter(a => a.id !== id);
  }
  until(id: string): number {
    const end = this.later[id];
    return typeof end === 'number' && end > nowMinute() ? end : 0;
  }
  setLater(id: string, defer: boolean, end?: number): boolean {
    if (!this.user) return false;
    this.revision++;
    const now = Date.now();
    const next = Object.fromEntries(Object.entries(this.later).filter(([k, v]) => k !== id && v > now));
    if (defer) next[id] = end ?? now + 15 * 60_000;
    const raw = JSON.stringify(next);
    lsSet(key(this.user), raw);
    this.revision++;
    return lsGet(key(this.user)) === raw;
  }
  refresh() { this.revision++; }
}

export const approvalFeed = new ApprovalFeed();
if (typeof window !== 'undefined') window.addEventListener('storage', e => {
  if (!e.key || e.key === key(approvalFeed.user)) approvalFeed.refresh();
});
