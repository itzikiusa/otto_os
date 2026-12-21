import { safeJsonParseArray } from './safeJson.ts';
import type { GoToEntry } from './sidebar.ts';
import type { Command } from './commands.svelte.ts';

/** Module commands always target the module's canonical home, wherever
 * invoked. Sidebar clicks keep their separate "resume my last item" policy. */
export function navigationCommands(
  entries: readonly GoToEntry[], hidden: readonly string[],
  navigate: (route: string) => unknown, home: (id: string) => string,
): Command[] {
  const hiddenSet = new Set(hidden);
  return entries.map(e => {
    const label = hiddenSet.has(e.route) ? 'Hidden in sidebar' : '';
    const destination = e.viaModule ? home(e.route) : e.route;
    return {
      id: e.id, title: e.title, group: 'Navigate',
      detail: label || e.detail,
      keywords: label ? label + ' ' + e.title.slice(6) + ' ' + e.keywords : e.keywords,
      run: () => navigate(destination),
    };
  });
}

/** The identity is ephemeral. A reloaded webview must reject commands that
 * were offered by the previous one even on an identical route. */
export function paneTarget(instance: string, user: string | undefined, workspace: string | null, route: string): string {
  return instance && user ? JSON.stringify([instance, user, workspace, route]) : '';
}
export function matchesPane(target: string, user: string | undefined, workspace: string | null, route: string | null): boolean {
  if (!target || !user || !route) return false;
  const [instance] = safeJsonParseArray<unknown>(target, []);
  return typeof instance === 'string' && !!instance && target === paneTarget(instance, user, workspace, route);
}

export function offeredCommand(commands: readonly Command[], id: string, target: string, liveTarget: string): Command | undefined {
  if (!target || target !== liveTarget) return;
  const matches = commands.filter(c => c.id === id);
  if (matches.length === 1 && !matches[0].disabled) return matches[0];
}

export function approvalUpdates() {
  let owner = '';
  const known = new Set<string>();
  return (user: string, approvals: readonly { id: string; title: string }[]): string => {
    if (owner !== user) { known.clear(); owner = user; }
    if (!user) return '';
    const fresh = approvals.filter(a => {
      if (known.has(a.id)) return false;
      known.add(a.id);
      return true;
    });
    if (!fresh.length) return '';
    const title = fresh[0].title.trim();
    const sentence = !title || /[\p{Sentence_Terminal}…]["'”’)]*$/u.test(title) ? title : title + '.';
    const summary = fresh.length === 1 ? ('Approval requested. ' + sentence).trimEnd() : fresh.length + ' new approval requests.';
    return summary + ' Press Command Shift A to review the evidence.';
  };
}
