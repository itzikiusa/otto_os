// Shared by the in-app command surfaces and the standalone ⌥Space panel.
import type { Session } from './api/types';
import type { Command } from './commands.svelte';
import { isBroadNonProjectRootClient, normalizeMacPrivatePath } from './fileUri.ts';
import { hiddenFromAgents, isForeground } from './stores/sessionBuckets.ts';

export function listedSession(s: Session): boolean {
  return !s.archived && isForeground(s) && !hiddenFromAgents(s);
}

export function focusSessionCommand(s: Session, run: () => void, active = false): Command {
  const cwd = s.kind === 'agent' && !s.connection_id ? s.cwd.replace(/\/+$/, '') : '';
  const folder = cwd.slice(cwd.lastIndexOf('/') + 1);
  return {
    id: `session.${s.id}`,
    title: `Focus ${s.title}${active ? ' · Active session' : ''}`,
    detail: [folder, s.provider].filter(Boolean).join(' · ') || 'Session',
    group: 'Session',
    keywords: `${s.provider} ${cwd}`,
    run,
  };
}

/** Keep common session rows short. For ambiguous names, expose enough of
 *  the folder to tell the destinations apart before pressing Enter. */
export function focusSessionCommands(
  sessions: readonly Session[], run: (s: Session) => unknown, activeId?: string | null,
): Command[] {
  const groups = new Map<string, number[]>();
  const rows = sessions.map((s, i) => {
    const cmd = focusSessionCommand(s, () => run(s), s.id === activeId);
    const key = s.title + '\0' + cmd.detail;
    const group = groups.get(key);
    if (group) group.push(i);
    else groups.set(key, [i]);
    return cmd;
  });
  for (const group of groups.values()) {
    if (group.length < 2) continue;
    const folders = group.map(i => sessionFolder(sessions[i])?.split('/').filter(Boolean) ?? []);
    let depth = 1;
    if (new Set(folders.map(f => f.join('/'))).size > 1) {
      while (folders.every(f => f.length > depth && f.at(-1 - depth) === folders[0].at(-1 - depth))) depth++;
      depth++;
    }
    const labels = folders.map(f => f.slice(-depth).join('/'));
    const seen = new Set<string>();
    const repeated = new Set<string>();
    for (const label of labels) {
      if (seen.has(label)) repeated.add(label);
      seen.add(label);
    }
    group.forEach((i, j) => {
      const s = sessions[i];
      const suffix = repeated.has(labels[j]) ? s.id.slice(-6) : '';
      rows[i].detail = [labels[j], s.provider, suffix].filter(Boolean).join(' · ') || 'Session';
    });
  }
  return rows;
}

/** Only a visible, local session can supply a folder to the IDE or Git. */
export function sessionFolder(s: Session | null): string | null {
  if (!s || !listedSession(s) || s.kind !== 'agent' || s.connection_id) return null;
  const root = normalizeMacPrivatePath(s.cwd);
  return root.startsWith('/') && !isBroadNonProjectRootClient(root) ? root : null;
}

/** Use the same root route as the IDE's file links. Its normal leave guards
 *  and multi-folder handling keep an already attached folder in its project. */
export function sessionFolderCommand(id: string, root: string, go: (path: string) => void): Command {
  return {
    id: `session-folder.${id}`,
    title: `Session folder in IDE · ${root.slice(root.lastIndexOf('/') + 1)}`,
    group: 'IDE',
    keywords: `open project editor ${root}`,
    run: () => go(`ide?${new URLSearchParams({ root })}`),
  };
}
