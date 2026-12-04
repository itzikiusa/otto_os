// Live Side-panel tab badges (git dirty count, activity tone, outputs count) and the
// aggregated one the closed panel's header toggle shows. Kept in the shell chunk so
// the git / activity stores stay out of the entry; registered on `sidePanelChrome.badges`.
import { plural } from '../lib/plural';
import { activity } from '../lib/stores/activity.svelte';
import { git } from '../lib/stores/git.svelte';
import { rightPanel } from '../lib/stores/rightPanel.svelte';
import { sidePanelChrome, type SidePanelAttention } from '../lib/stores/sidePanelChrome.svelte';
import { ws } from '../lib/stores/workspace.svelte';

class SidePanelBadges {
  /** Live tab badges (shown on the tabs, and aggregated on the header toggle while closed). */
  readonly activeSid = $derived(rightPanel.session ? (ws.activeSession?.id ?? null) : null);
  readonly gitDirtyCount = $derived(git.primaryStatus?.changes.length ?? 0);
  readonly outputsCount = $derived(this.activeSid ? activity.artifacts(this.activeSid).length : 0);
  readonly activityTone = $derived.by((): 'error' | 'working' | null => {
    const sid = this.activeSid;
    if (!sid) return null;
    if (activity.trail(sid).some((e) => e.level === 'error')) return 'error';
    if (ws.statusMap[sid] === 'working' || activity.tasks(sid).some((t) => t.status === 'in_progress')) return 'working';
    return null;
  });
  /** The most urgent badge of the tabs available here, for the closed panel's toggle. */
  readonly attention = $derived.by((): SidePanelAttention | null => {
    const has = (id: string) => rightPanel.tabs.some((t) => t.id === id);
    const parts: string[] = [];
    let tone: 'error' | 'working' | 'warn' | 'subtle' | null = null;
    if (this.activityTone && has('activity')) {
      tone = this.activityTone;
      parts.push(tone === 'error' ? 'Activity has an error' : 'Agent working');
    }
    const n = this.gitDirtyCount;
    if (n > 0 && has('git')) {
      tone ??= 'warn';
      parts.push(plural(n, 'uncommitted change'));
    }
    const o = this.outputsCount;
    if (o > 0 && has('outputs')) {
      tone ??= 'subtle';
      parts.push(plural(o, 'output'));
    }
    return tone ? { tone, text: parts.join(' · ') } : null;
  });
}

export const sidePanelBadges = new SidePanelBadges();
sidePanelChrome.badges = sidePanelBadges;
