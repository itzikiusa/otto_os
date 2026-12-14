// Installed after first paint. Project the same daemon notices into the
// bell and Home without persisting titles, arguments or provider payloads.
import { appLive } from '../live';
import { SvelteSet } from 'svelte/reactivity';
import { collectWork } from '../workAttention';
import { approvalFeed } from './approvalFeed.svelte';
import { notifications } from './notifications.svelte';
import { ws } from './workspace.svelte';

class WorkAttention {
  private closed = new SvelteSet<string>();
  private events = $derived(collectWork(notifications.notices));
  private current = $derived(this.events.filter(e => !e.notice.read && e.workspace === ws.currentId &&
    !e.id.startsWith('approval:') && !(e.run && this.closed.has(e.run) && (e.label === 'Approval' || e.label === 'Blocked'))));
  private active = $derived(new Set(ws.activeWorkflowRuns.map(r => r.run_id)));
  updates = $derived(this.current.filter(e => (!e.run || !this.active.has(e.run)) && !approvalFeed.until(e.revision)));
  later = $derived(this.current.filter(e => !!approvalFeed.until(e.revision)));

  install() {
    const stop = appLive.on(['workflow_run_updated'], e => {
      if (typeof e.run_id !== 'string') return;
      if (['error', 'success', 'canceled'].includes(String(e.status))) {
        this.closed.add(e.run_id);
        if (this.closed.size > 500) this.closed.delete(this.closed.values().next().value!);
      }
    });
    notifications.workCount = () => this.updates.length;
    notifications.project = () => {
      const skip = new Set<string>();
      for (const event of this.events) {
        // Keep the original notice if its approval source hasn't loaded.
        const hidden = (event.id.startsWith('approval:') && approvalFeed.knows(event.id.slice(9))) ||
          approvalFeed.until(event.revision) ||
          (event.run && this.closed.has(event.run) && (event.label === 'Approval' || event.label === 'Blocked'));
        for (const id of event.ids) if (hidden || id !== event.notice.id) skip.add(id);
      }
      return notifications.notices.filter(n => !skip.has(n.id));
    };
    return () => { stop(); notifications.project = notifications.workCount = null; this.closed.clear(); };
  }
}

export const workAttention = new WorkAttention();
