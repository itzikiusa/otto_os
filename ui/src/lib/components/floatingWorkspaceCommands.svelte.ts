// The standalone ⌥Space window has no App command registry. Each invocation
// owns one immutable account + workspace selection through all its awaits.
import { api } from '../api/client';
import type { Repo, Session, WorkspaceWithRole } from '../api/types';
import type { Command } from '../commands.svelte';
import { openInOtto } from '../desktop';
import { focusSessionCommands, listedSession } from '../paletteSessions';
import { availableModules, goToEntries } from '../sidebar';
import { auth } from '../stores/auth.svelte';
import { plugins } from '../stores/plugins.svelte';
import { sessionRoute } from '../stores/sessionBuckets';
import { visibleOnThisDevice } from '../stores/workspace.svelte';

export class FloatingWorkspaceCommands {
  commands = $state.raw<Command[]>([]);
  workspaces = $state.raw<WorkspaceWithRole[]>([]);
  failed = $state('');
  loading = $state(false);
  private active: AbortController | null = null;
  private loadedAt = 0;
  private owner = '';
  private readonly workspace: () => string | null;

  constructor(workspace: () => string | null) { this.workspace = workspace; }

  /** Includes capability changes made without signing out. */
  get scope(): string {
    return auth.phase === 'ready' && auth.me
      ? JSON.stringify([auth.me.id, this.workspace(), auth.me.is_root, auth.capabilities])
      : '';
  }

  cancel(): void {
    this.active?.abort();
    this.active = null;
    this.loading = false;
  }

  async load(force = false): Promise<void> {
    const owner = this.scope;
    if (owner === this.owner && (this.active || !force && Date.now() - this.loadedAt < 15_000)) return;
    this.cancel();
    const w = this.workspace();
    const navigate = (route?: string) => owner === this.scope ? openInOtto(route) : undefined;
    const go = (route?: string) => () => navigate(route);
    const base = (): Command[] => {
      const entries = plugins.list.filter(p => auth.canPlugin(p.slug, 'view'))
        .map(p => ({ id: 'plugin/' + p.slug, icon: p.icon, label: p.name }));
      return [
        { id: 'bar.open-otto', title: 'Open Otto', group: 'Navigate', keywords: 'main window app show', run: go() },
        ...goToEntries(availableModules(f => auth.can(f, 'view'), entries))
          .map(e => ({ id: e.id, title: e.title, group: 'Navigate', detail: e.detail, keywords: e.keywords, run: go(e.route) })),
        { id: 'core.go-settings', title: 'Go to Settings', group: 'Navigate', keywords: 'preferences appearance', run: go('settings/appearance') },
      ];
    };
    if (owner !== this.owner || !owner) {
      this.owner = owner;
      this.workspaces = [];
      this.commands = owner ? base() : [];
    }
    this.failed = '';
    this.loadedAt = 0;
    if (!owner) return;

    this.loading = true;
    const ctrl = this.active = new AbortController();
    const failures: string[] = [];
    const rows = <T>(source: string, path: string): Promise<T[]> =>
      api.get<T[]>(path, ctrl.signal).catch(() => { failures.push(source); return []; });
    try {
      const [workspaces, sessions, repos] = await Promise.all([
        rows<WorkspaceWithRole>('workspaces', '/workspaces'),
        w && auth.can('agents', 'view') ? rows<Session>('sessions', '/workspaces/' + w + '/sessions?archived=false&foreground=true') : [],
        w && auth.can('git', 'view') ? rows<Repo>('repositories', '/workspaces/' + w + '/repos') : [],
        plugins.load(),
      ]);
      if (ctrl.signal.aborted || this.scope !== owner) return;
      this.workspaces = workspaces;
      const pool = new Map(sessions.map(s => [s.id, s]));
      this.commands = [
        ...base(),
        ...focusSessionCommands(sessions.filter(s => s.workspace_id === w && listedSession(s) && visibleOnThisDevice(s)),
          s => navigate(sessionRoute(s, s.id, pool))),
        ...repos.filter(r => r.workspace_id === w)
          .map(r => ({ id: 'repo.' + r.id, title: 'Open repository ' + r.name, group: 'Git', keywords: 'repository ' + r.path, run: go('git/' + r.id) })),
      ];
      this.failed = failures.join(', ');
      if (!this.failed) this.loadedAt = Date.now();
    } finally {
      if (this.active === ctrl) this.cancel();
    }
  }
}
